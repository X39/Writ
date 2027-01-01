//! Saving the state of all scripts, and going on with it later (spec 2.13).
//!
//! `Runtime::save` writes what the loaded program has done so far: the globals, the tasks
//! with their calls, the script fields of the entities, and every object that one of them
//! still reaches. `RuntimeBuilder::restore` takes the place of `build` and goes on from
//! there. The program itself is not in the bytes. Places in its code are numbers of
//! exactly these modules, so `restore` accepts no others.
//!
//! The bytes begin with a mark, the version of the format and a digest of each module, and
//! end with a checksum. Neither protects against somebody who changes them on purpose.
//! So `restore` trusts nothing that it reads: whatever could lead outside of a table, of
//! the code or of the heap is an error.

mod hooks;
mod read;
mod write;

use std::mem::{replace, take};

use rustc_hash::FxHashMap;
use thiserror::Error;
use writ_module::HookKind;
use writ_module::heap::read_string;

use crate::error::RuntimeError;
use crate::host::{RequestId, RuntimeHost};
use crate::loader::LoadedModule;
use crate::runtime::{Runtime, RuntimeBuilder, new_heap};

const MARK: &[u8; 8] = b"WRITSAVE";
/// Changes with every change of what `write` writes.
const FORMAT: u16 = 2;

/// Why the state cannot be saved now.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum SaveError {
    /// The host did not answer this request yet (spec 2.13.1). Once it has, with
    /// `Runtime::confirm`, the state can be saved, even before the task goes on.
    #[error("the host did not answer request {} yet", .0.0)]
    RequestOpen(RequestId),
    /// A `defer` handler runs, or a task waits for the handlers of its children.
    #[error("a `defer` handler runs")]
    HandlerRuns,
    /// A script looks for the one entity of a type, or an entity is being made or
    /// destroyed: between the two, its `on create` or `on destroy` runs.
    #[error("an entity is being made or destroyed")]
    EntityChanges,
    /// The debugger has stopped a task.
    #[error("the debugger has stopped a task")]
    Debugger,
    /// `RuntimeHost::held_values` gives strings, arrays or other objects. They would be
    /// gone.
    #[error("the host holds objects of the scripts")]
    HostHoldsObjects,
    /// The `on serialize` of an object has crashed, it would have to wait for the host, or it
    /// takes more instructions than `RuntimeBuilder::with_start_limit` allows.
    #[error("the `on serialize` of `{type_name}` failed: {reason}")]
    Hook { type_name: String, reason: String },
    /// A value names an object that is not there. The host can cause this if it gives a
    /// script an object that it kept without `RuntimeHost::held_values`.
    #[error("a value names an object that is not there any more")]
    LostObject,
    /// The runtime cannot read its own bytes, which the hooks need. This is a fault in it.
    #[error("the state was written, but cannot be read")]
    Unreadable,
    /// A module that was not read from bytes, and that cannot be written.
    #[error("the module `{0}` cannot be written")]
    Module(String),
}

/// Why a saved state cannot go on. Nothing of it is restored then.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum RestoreError {
    /// The modules cannot be loaded, whatever was saved.
    #[error(transparent)]
    Load(#[from] RuntimeError),
    /// The state belongs to a program with another module of this name, or without it.
    #[error("the saved state belongs to another version of the module `{name}`")]
    OtherModule { name: String },
    /// It was saved with `RuntimeBuilder::with_gc` and is restored without, or the other
    /// way round.
    #[error("the saved state belongs to the other kind of heap")]
    OtherHeap,
    /// Another version of the runtime has written the bytes, or they are something else.
    #[error("the saved state has another format")]
    OtherFormat,
    #[error("the saved state is damaged")]
    Damaged,
}

impl<H: RuntimeHost> Runtime<H> {
    /// Write the state of all scripts, for `RuntimeBuilder::restore`.
    ///
    /// This works between any two instructions: for tasks that the host has answered, that
    /// wait for another task, or whose instruction limit has ended, also inside of an
    /// atomic section. Nothing changes, and the runtime can go on.
    ///
    /// An `on serialize` runs for every object and every living entity that is written, if
    /// its type has one: the oldest object first, and after them the entities in the order
    /// of their handles. It works on a copy of the whole state. What it changes is in the
    /// bytes, but not in this runtime, which goes on with what it had. What it asks the host
    /// for is real, and the host has to answer at once. If a hook crashes or has to wait,
    /// nothing is saved. The fields of components, and entities without script fields, belong
    /// to the host, so no hook runs for them.
    ///
    /// What is saved: every task that is not done, with its calls; the end of the tasks that
    /// the host has started and not forgotten with `Runtime::forget_task`, or whose handle a
    /// script still has; the globals; the script
    /// fields of the entities; objects that wait for their `on finalize`, and the
    /// descriptions of types that `typeof` has given. Of the objects only those are written
    /// that something still reaches. The same state gives the same bytes.
    ///
    /// What is not saved: the program, the entities and components of the host, and the
    /// registers in the stack trace of a crash. Handles of entities are written as they are.
    pub fn save(&mut self) -> Result<Vec<u8>, SaveError> {
        let bytes = write::save(self)?;
        if self.program().serialize.is_empty() {
            return Ok(bytes);
        }
        let heap = replace(&mut self.heap, new_heap(self.uses_gc));
        let scheduler = take(&mut self.scheduler);
        let reflection = take(&mut self.reflection);
        let result = read::restore(self, &bytes)
            .map_err(|_| SaveError::Unreadable)
            .and_then(|()| hooks::before_saving(self))
            .and_then(|()| write::save(self));
        self.heap = heap;
        self.scheduler = scheduler;
        self.reflection = reflection;
        result
    }

    fn program(&self) -> &Program {
        self.program
            .get_or_init(|| Program::new(&self.domain.modules))
    }
}

impl<H: RuntimeHost> RuntimeBuilder<H> {
    /// Load the same modules as the runtime that was saved, and go on with its state.
    ///
    /// Take this instead of `build`. No start value of a global is worked out, and the host
    /// is asked for nothing: only `RuntimeHost::on_module_load` is called. The handles of
    /// tasks, and those of entities, are the same as before.
    ///
    /// Only an `on deserialize` can ask it for something. It runs here for the same objects
    /// as `on serialize`, and in the same order, before any task goes on. The host has to
    /// answer at once. If a hook crashes or has to wait, the log says so, and everything else
    /// goes on.
    ///
    /// The bytes can come from anywhere. Damaged ones give an error. If somebody has
    /// changed them so that they still fit the program, the scripts go on with what they
    /// say: they may then crash, which is the crash of a task as always, or run for ever, as
    /// a script can do anyway.
    pub fn restore(self, bytes: &[u8]) -> Result<Runtime<H>, RestoreError> {
        let mut runtime = self.load()?;
        read::restore(&mut runtime, bytes)?;
        hooks::after_restoring(&mut runtime);
        Ok(runtime)
    }
}

/// What is the same for every state of a loaded program.
pub(crate) struct Program {
    digests: Vec<Option<u128>>,
    /// The hooks by the keys of their types: the module and the method.
    serialize: FxHashMap<u32, (usize, usize)>,
    deserialize: FxHashMap<u32, (usize, usize)>,
}

impl Program {
    fn new(modules: &[LoadedModule]) -> Self {
        let hooks = |kind| {
            let types = modules.iter().enumerate().flat_map(|(module_idx, loaded)| {
                let rows = 0..loaded.module.type_defs.len();
                rows.map(move |row| (module_idx, row, &loaded.module))
            });
            let hooks = types.filter_map(|(module_idx, row, module)| {
                let hook = module.type_hook_index(row, kind)?;
                Some((((module_idx as u32) << 16) | row as u32, (module_idx, hook)))
            });
            hooks.collect()
        };
        Self {
            digests: modules.iter().map(digest).collect(),
            serialize: hooks(HookKind::Serialize),
            deserialize: hooks(HookKind::Deserialize),
        }
    }
}

/// What a module contains, in 16 bytes. `None` for one that cannot be written.
///
/// This finds every difference between two modules that were made without bad intent. It
/// is FNV-1a, which somebody can outwit who wants to.
fn digest(loaded: &LoadedModule) -> Option<u128> {
    let bytes = loaded.module.to_bytes().ok()?;
    let start = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    Some(bytes.iter().fold(start, |sum: u128, &byte| {
        (sum ^ u128::from(byte)).wrapping_mul(0x0000_0000_0100_0000_0000_0000_0000_013b)
    }))
}

/// Finds every single byte that has changed. FNV-1a as well.
fn checksum(bytes: &[u8]) -> u64 {
    let start = 0xcbf2_9ce4_8422_2325;
    bytes.iter().fold(start, |sum: u64, &byte| {
        (sum ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

fn module_name(loaded: &LoadedModule) -> String {
    let module = &loaded.module;
    let name = read_string(&module.string_heap, module.header.module_name);
    name.unwrap_or("?").to_string()
}
