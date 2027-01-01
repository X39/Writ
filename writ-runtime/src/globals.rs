//! The global variables of the loaded modules, and how they get their start values.

use crate::error::RuntimeError;
use crate::host::RuntimeHost;
use crate::runtime::Runtime;
use crate::value::Value;

/// The values of all globals, by module and by row of the GlobalDef table.
#[derive(Debug, Default)]
pub struct Globals {
    pub(crate) values: Vec<Vec<Value>>,
    /// The module and the row whose start value is worked out now. Those behind it have
    /// none yet. `None` once the modules are loaded.
    starting: Option<(usize, usize)>,
    /// How many instructions may still run, if the host waits for them and has a limit.
    pub(crate) steps_left: Option<u64>,
}

impl Globals {
    /// The place of a global, or why a script cannot use it.
    pub(crate) fn place(
        &mut self,
        module_idx: usize,
        row: usize,
    ) -> Result<&mut Value, &'static str> {
        if self
            .starting
            .is_some_and(|starting| (module_idx, row) >= starting)
        {
            return Err("is used before it has its start value");
        }
        let values = self.values.get_mut(module_idx);
        let value = values.and_then(|values| values.get_mut(row));
        value.ok_or("does not exist")
    }
}

impl<H: RuntimeHost> Runtime<H> {
    /// Give all globals their start values (spec 1.23.1).
    pub(crate) fn start_globals(&mut self) -> Result<(), RuntimeError> {
        self.scheduler.globals.steps_left = self.start_limit;
        let modules = self.domain.modules.iter();
        let values = modules.map(|loaded| vec![Value::Void; loaded.module.global_defs.len()]);
        self.scheduler.globals.values = values.collect();
        for module_idx in 0..self.domain.modules.len() {
            for row in 0..self.scheduler.globals.values[module_idx].len() {
                self.scheduler.globals.starting = Some((module_idx, row));
                let value = self.start_value(module_idx, row).map_err(|reason| {
                    let module = &self.domain.modules[module_idx].module;
                    let name = module.global_defs[row].name;
                    let name = writ_module::heap::read_string(&module.string_heap, name);
                    RuntimeError::LoadError(format!(
                        "the global `{}` cannot get its start value: {reason}",
                        name.unwrap_or("?")
                    ))
                })?;
                self.scheduler.globals.values[module_idx][row] = value;
            }
        }
        self.scheduler.globals.starting = None;
        self.scheduler.globals.steps_left = None;
        Ok(())
    }

    /// Run the code of one start value to its end.
    fn start_value(&mut self, module_idx: usize, row: usize) -> Result<Value, String> {
        let module = &self.domain.modules[module_idx];
        let init = module.module.global_defs[row].init;
        if init.is_null() {
            return Ok(Value::Void);
        }
        let method = (init.table_id() == 7).then(|| init.row_index()).flatten();
        let method = method.and_then(|row| (row as usize).checked_sub(1));
        let method = method.filter(|method| *method < module.decoded_bodies.len());
        let method = method.ok_or("its method is not there")?;
        let value = self.run_aside(module_idx, method, vec![]);
        value.map_err(|failure| failure.reason)
    }
}
