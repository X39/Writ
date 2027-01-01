//! Code of a script that runs to its end while the host waits for it: the start values of
//! globals, and the hooks around saving.

use crate::dispatch::ExecutionResult;
use crate::gc::{GcHeap, GcStats};
use crate::host::{HostRequest, HostResponse, LogLevel, RequestId, RuntimeHost};
use crate::runtime::Runtime;
use crate::scheduler::Scheduler;
use crate::task::TaskState;
use crate::value::{TaskId, Value};

/// Why such code has no result.
pub(crate) struct Failure {
    pub reason: String,
    /// Otherwise it had to wait for the host or took too long. Nobody has heard of it yet.
    pub is_crash: bool,
}

impl<H: RuntimeHost> Runtime<H> {
    /// Run a method to its end. All other tasks stand still, and the host has to answer at
    /// once. Code that waits or takes too many steps ends where it is, without its `defer`
    /// handlers.
    pub(crate) fn run_aside(
        &mut self,
        module_idx: usize,
        method_idx: usize,
        args: Vec<Value>,
    ) -> Result<Value, Failure> {
        self.exchange_scheduler(Scheduler::new(), |runtime| {
            let module = &runtime.domain.modules[module_idx];
            let task_id = runtime
                .scheduler
                .create_task(method_idx, args, None, module);
            runtime.set_module(task_id, module_idx);
            loop {
                match runtime.scheduler.task_state(task_id) {
                    Some(TaskState::Completed) => {
                        let value = runtime.return_value(task_id);
                        return Ok(value.unwrap_or_default());
                    }
                    Some(TaskState::Cancelled) | None => {
                        let crash = runtime.crash_info(task_id);
                        let reason = crash.map(|crash| crash.format_stacktrace());
                        return Err(Failure {
                            reason: reason.unwrap_or("it was cancelled".into()),
                            is_crash: true,
                        });
                    }
                    Some(_) => {}
                }
                let ran = runtime.scheduler.run_one_task(
                    &runtime.domain.modules,
                    runtime.user_module_idx,
                    &runtime.dispatch_table,
                    runtime.heap.as_mut(),
                    &mut WithoutDebugger(&mut runtime.host),
                    0,
                    &mut runtime.next_request_id,
                    &mut runtime.reflection,
                );
                let stands = ran.is_none() && runtime.scheduler.ready_queue.is_empty();
                if stands || matches!(ran, Some((_, ExecutionResult::OutOfSteps))) {
                    let reason = match runtime.scheduler.globals.steps_left {
                        Some(0) => "it takes more instructions than the host allows",
                        _ => "it waits, but the host has to answer at once here",
                    };
                    runtime.abandon(task_id);
                    return Err(Failure {
                        reason: reason.into(),
                        is_crash: false,
                    });
                }
            }
        })
    }

    /// End a task and its children now. No code of them runs any more.
    fn abandon(&mut self, task_id: TaskId) {
        for task in self.scheduler.tasks.values_mut() {
            let frames = task.call_stack.iter_mut();
            frames.for_each(|frame| frame.defer_stack.clear());
        }
        self.scheduler.cancel_task_tree(
            task_id,
            &self.domain.modules,
            self.user_module_idx,
            &self.dispatch_table,
            self.heap.as_mut(),
            &mut WithoutDebugger(&mut self.host),
            &mut self.next_request_id,
            &mut self.reflection,
        );
    }

    /// Do something with other tasks, but with the same globals and entities.
    fn exchange_scheduler<R>(
        &mut self,
        scheduler: Scheduler,
        run: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let mut waiting = std::mem::replace(&mut self.scheduler, scheduler);
        let mut share = |aside: &mut Scheduler| {
            std::mem::swap(&mut aside.globals, &mut waiting.globals);
            std::mem::swap(&mut aside.entity_registry, &mut waiting.entity_registry);
            // No two tasks ever have the same handle.
            aside.next_task_index = aside.next_task_index.max(waiting.next_task_index);
            waiting.next_task_index = aside.next_task_index;
        };
        share(&mut self.scheduler);
        let result = run(self);
        share(&mut self.scheduler);
        self.scheduler = waiting;
        result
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
