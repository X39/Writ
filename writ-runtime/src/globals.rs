//! The global variables of the loaded modules, and how they get their start values.

use crate::error::RuntimeError;
use crate::gc::{GcHeap, GcStats};
use crate::host::{HostRequest, HostResponse, LogLevel, RequestId, RuntimeHost};
use crate::runtime::Runtime;
use crate::task::TaskState;
use crate::value::Value;

/// The values of all globals, by module and by row of the GlobalDef table.
#[derive(Debug, Default)]
pub struct Globals {
    pub(crate) values: Vec<Vec<Value>>,
    /// The module and the row whose start value is worked out now. Those behind it have
    /// none yet. `None` once the modules are loaded.
    starting: Option<(usize, usize)>,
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
        let task_id = self.scheduler.create_task(method, vec![], None, module);
        self.set_module(task_id, module_idx);
        let end = loop {
            match self.scheduler.task_state(task_id) {
                Some(TaskState::Completed) => {
                    let task = self.scheduler.tasks.get(&task_id);
                    break Ok(task
                        .and_then(|task| task.return_value)
                        .unwrap_or(Value::Void));
                }
                Some(TaskState::Cancelled) | None => {
                    let crash = self.crash_info(task_id);
                    break Err(
                        crash.map_or("it was cancelled".into(), |crash| crash.format_stacktrace())
                    );
                }
                Some(_) => {}
            }
            let ran = self.scheduler.run_one_task(
                &self.domain.modules,
                self.user_module_idx,
                &self.dispatch_table,
                self.heap.as_mut(),
                &mut WithoutDebugger(&mut self.host),
                0,
                &mut self.next_request_id,
                &mut self.reflection,
            );
            if ran.is_none() && self.scheduler.ready_queue.is_empty() {
                break Err("it waits, but the host has to answer at once while it loads".into());
            }
        };
        // Whatever it started has ended with it.
        self.scheduler.tasks.clear();
        self.scheduler.ready_queue.clear();
        end
    }
}

/// The host without its debugger, which could not stop here: there is no runtime yet.
struct WithoutDebugger<'a, H>(&'a mut H);

impl<H: RuntimeHost> RuntimeHost for WithoutDebugger<'_, H> {
    fn on_request(&mut self, id: RequestId, request: &HostRequest) -> HostResponse {
        self.0.on_request(id, request)
    }

    fn held_values(&self) -> Vec<Value> {
        self.0.held_values()
    }

    fn on_log(&mut self, level: LogLevel, message: &str) {
        self.0.on_log(level, message);
    }

    fn on_extern_call_with_heap(
        &mut self,
        id: RequestId,
        request: &HostRequest,
        heap: &mut dyn GcHeap,
    ) -> Option<HostResponse> {
        self.0.on_extern_call_with_heap(id, request, heap)
    }

    fn on_gc_complete(&mut self, stats: &GcStats) {
        self.0.on_gc_complete(stats);
    }

    fn debug_enabled(&self) -> bool {
        false
    }
}
