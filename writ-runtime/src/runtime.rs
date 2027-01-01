use crate::dispatch::{DispatchTable, finalize_hook, type_of_answer};
use crate::domain::Domain;
use crate::entity::{EntityRegistry, EntityState, EntityType};
use crate::error::{CrashInfo, RuntimeError};
use crate::gc::{GcHeap, GcStats, MarkSweepHeap};
use crate::heap::{BumpHeap, HeapObject};
use crate::host::{HostRequest, HostResponse, NullHost, RequestId, RuntimeHost};
use crate::reflection::ReflectionIndex;
use crate::save::Program;
use crate::scheduler::Scheduler;
use crate::task::{SuspendReason, TaskState};
use crate::value::{EntityId, HeapRef, TaskId, Value};
use std::sync::OnceLock;
use writ_module::HookKind;

/// Execution budget for a tick.
#[derive(Debug, Clone, Copy)]
pub enum ExecutionLimit {
    /// Maximum number of instructions per task per tick.
    Instructions(u64),
    /// No limit -- run until all tasks complete or suspend.
    None,
}

/// Result of a single tick.
#[derive(Debug)]
pub enum TickResult {
    /// All tasks have completed or been cancelled.
    AllCompleted,
    /// Some tasks are suspended waiting for host responses.
    TasksSuspended(Vec<PendingRequest>),
    /// Execution budget was exhausted with tasks still ready.
    ExecutionLimitReached,
    /// No tasks exist in the scheduler.
    Empty,
}

/// A pending host request from a suspended task.
#[derive(Debug, Clone)]
pub struct PendingRequest {
    pub task_id: TaskId,
    pub request_id: RequestId,
    pub request: HostRequest,
}

/// Builder for constructing a Runtime with configurable host.
pub struct RuntimeBuilder<H: RuntimeHost = NullHost> {
    module: writ_module::Module,
    libraries: Vec<writ_module::Module>,
    host: H,
    use_gc: bool,
    start_limit: Option<u64>,
}

impl RuntimeBuilder<NullHost> {
    /// Create a new builder with the given user module and a default NullHost.
    pub fn new(module: writ_module::Module) -> Self {
        RuntimeBuilder {
            module,
            libraries: Vec::new(),
            host: NullHost::default(),
            use_gc: false,
            start_limit: None,
        }
    }

    /// Create a builder by compiling Writ source code on the fly.
    ///
    /// Requires the `compiler` feature: `writ-runtime = { features = ["compiler"] }`.
    ///
    /// The source string must be `'static` (use `Box::leak` if needed). For large
    /// programs, consider spawning on a thread with 16 MB stack.
    #[cfg(feature = "compiler")]
    pub fn from_source(src: &'static str) -> Result<Self, RuntimeError> {
        let bytes = writ_compiler::compile_source(src).map_err(RuntimeError::LoadError)?;
        let module = writ_module::Module::from_bytes(&bytes)
            .map_err(|e| RuntimeError::LoadError(format!("deserialize: {}", e)))?;
        Ok(Self::new(module))
    }
}

impl<H: RuntimeHost> RuntimeBuilder<H> {
    /// Replace the host with a different implementation.
    pub fn with_host<H2: RuntimeHost>(self, host: H2) -> RuntimeBuilder<H2> {
        RuntimeBuilder {
            module: self.module,
            libraries: self.libraries,
            host,
            use_gc: self.use_gc,
            start_limit: self.start_limit,
        }
    }

    /// Add a pre-compiled library module. Libraries are loaded between the
    /// `writ-runtime` virtual module and the user module, so the user module
    /// can reference types and functions defined in libraries.
    ///
    /// Call this multiple times to add several libraries. They are loaded in
    /// the order they are added.
    pub fn with_library(mut self, library: writ_module::Module) -> Self {
        self.libraries.push(library);
        self
    }

    /// Add a library module by compiling Writ source code on the fly.
    ///
    /// Requires the `compiler` feature.
    #[cfg(feature = "compiler")]
    pub fn with_library_source(self, src: &'static str) -> Result<Self, RuntimeError> {
        let bytes = writ_compiler::compile_source(src).map_err(RuntimeError::LoadError)?;
        let module = writ_module::Module::from_bytes(&bytes)
            .map_err(|e| RuntimeError::LoadError(format!("deserialize: {}", e)))?;
        Ok(self.with_library(module))
    }

    /// Use MarkSweepHeap instead of the default BumpHeap.
    pub fn with_gc(mut self) -> Self {
        self.use_gc = true;
        self
    }

    /// How many instructions may run while the host waits for them: for the start values of
    /// all globals together in `build`, for all `on serialize` in one `Runtime::save`, and
    /// for all `on deserialize` in `restore`. Without this, one that never ends stops the
    /// host for ever.
    ///
    /// A start value beyond it is an error of `build` that names the variable. The limit
    /// also ends an endless recursion before it has used up the memory, and it counts inside
    /// of atomic sections. Code that it stops ends where it is, without `defer` handlers.
    /// What a single instruction does, such as making a very long array, it does not limit.
    pub fn with_start_limit(mut self, instructions: u64) -> Self {
        self.start_limit = Some(instructions);
        self
    }

    /// Build the Runtime, loading the virtual module, libraries, and user module into a Domain.
    /// The globals get their start values, which can ask the host for something.
    pub fn build(self) -> Result<Runtime<H>, RuntimeError> {
        let mut runtime = self.load()?;
        runtime.start_globals()?;
        Ok(runtime)
    }

    /// Load the modules. The globals have no values yet.
    pub(crate) fn load(mut self) -> Result<Runtime<H>, RuntimeError> {
        let mut domain = Domain::new();

        // Add virtual module at index 0
        domain.add_module(crate::virtual_module::build_writ_runtime_module())?;
        // Add library modules at indices 1..N
        for lib in self.libraries {
            domain.add_module(lib)?;
        }
        // Fire pre-load hook for user module only (virtual module and libraries are trusted)
        {
            let view = crate::host::ModuleAttributeView::new(&self.module);
            if let Err(reason) = self.host.on_module_load(&view) {
                return Err(RuntimeError::LoadError(format!(
                    "module rejected by host: {}",
                    reason
                )));
            }
        }
        // Add user module last
        let user_idx = domain.add_module(self.module)?;
        // Resolve cross-module references
        domain.resolve_refs()?;
        // Build dispatch table
        let dispatch_table = domain.build_dispatch_table();

        Ok(Runtime {
            domain,
            dispatch_table,
            user_module_idx: user_idx,
            scheduler: Scheduler::new(),
            heap: new_heap(self.use_gc),
            host: self.host,
            next_request_id: 1,
            reflection: ReflectionIndex::new(),
            uses_gc: self.use_gc,
            start_limit: self.start_limit,
            program: OnceLock::new(),
        })
    }
}

/// The main runtime entry point. Manages module execution, task scheduling,
/// and host communication.
pub struct Runtime<H: RuntimeHost = NullHost> {
    pub(crate) domain: Domain,
    pub(crate) dispatch_table: DispatchTable,
    pub(crate) user_module_idx: usize,
    pub(crate) scheduler: Scheduler,
    pub(crate) heap: Box<dyn GcHeap>,
    pub(crate) host: H,
    pub(crate) next_request_id: u32,
    pub(crate) reflection: ReflectionIndex,
    pub(crate) uses_gc: bool,
    pub(crate) start_limit: Option<u64>,
    /// What `save` has to know about the modules. Worked out once, with the first one.
    pub(crate) program: OnceLock<Program>,
}

pub(crate) fn new_heap(uses_gc: bool) -> Box<dyn GcHeap> {
    match uses_gc {
        true => Box::new(MarkSweepHeap::new()),
        false => Box::new(BumpHeap::new()),
    }
}

impl<H: RuntimeHost> Runtime<H> {
    /// Execute one tick of the runtime. Runs ready tasks within the given budget.
    ///
    /// Returns a TickResult describing the outcome:
    /// - AllCompleted: all tasks finished or were cancelled
    /// - TasksSuspended: some tasks are waiting for host responses
    /// - ExecutionLimitReached: budget exhausted with tasks still ready
    /// - Empty: no tasks in the scheduler
    pub fn tick(&mut self, _delta_time: f64, limit: ExecutionLimit) -> TickResult {
        if self.scheduler.tasks.is_empty() {
            return TickResult::Empty;
        }

        let per_task_limit = match limit {
            ExecutionLimit::Instructions(n) => n,
            ExecutionLimit::None => 0, // 0 means no limit in run_one_task
        };

        // Run all ready tasks (one pass through the queue)
        let mut ran_any = false;
        let initial_ready = self.scheduler.ready_queue.len();
        for _ in 0..initial_ready {
            if self.scheduler.ready_queue.is_empty() {
                break;
            }
            let result = self.scheduler.run_one_task(
                &self.domain.modules,
                self.user_module_idx,
                &self.dispatch_table,
                self.heap.as_mut(),
                &mut self.host,
                per_task_limit,
                &mut self.next_request_id,
                &mut self.reflection,
            );
            if result.is_some() {
                ran_any = true;
            }
        }

        self.scheduler.drop_forgotten();

        // Determine tick result
        self.classify_tick_result(ran_any)
    }

    /// Classify the current scheduler state into a TickResult.
    fn classify_tick_result(&self, ran_any: bool) -> TickResult {
        let has_ready = !self.scheduler.ready_queue.is_empty();
        let mut pending = Vec::new();
        let mut has_non_terminal = false;

        for task in self.scheduler.tasks.values() {
            match task.state {
                TaskState::Ready | TaskState::Running => {
                    has_non_terminal = true;
                }
                TaskState::Suspended => {
                    has_non_terminal = true;
                    if let Some((req_id, ref req)) = task.pending_request {
                        pending.push(PendingRequest {
                            task_id: task.id,
                            request_id: req_id,
                            request: req.clone(),
                        });
                    }
                }
                TaskState::Completed | TaskState::Cancelled => {}
            }
        }

        if has_ready {
            TickResult::ExecutionLimitReached
        } else if !pending.is_empty() {
            TickResult::TasksSuspended(pending)
        } else if !has_non_terminal {
            TickResult::AllCompleted
        } else if !ran_any {
            TickResult::Empty
        } else {
            TickResult::AllCompleted
        }
    }

    /// Confirm a pending host request, resuming the suspended task.
    pub fn confirm(
        &mut self,
        request_id: RequestId,
        response: HostResponse,
    ) -> Result<(), RuntimeError> {
        // Find the task with this pending request
        let task_id = self
            .scheduler
            .tasks
            .values()
            .find(|t| {
                t.state == TaskState::Suspended
                    && t.pending_request
                        .as_ref()
                        .is_some_and(|(id, _)| *id == request_id)
            })
            .map(|t| t.id);

        let task_id = task_id.ok_or_else(|| {
            RuntimeError::ExecutionError(format!(
                "no suspended task found for request {:?}",
                request_id
            ))
        })?;

        let task = self.scheduler.tasks.get_mut(&task_id).unwrap();

        if task.questions.waits {
            task.answer(response);
            task.state = TaskState::Ready;
            task.suspend_reason = None;
            self.scheduler.ready_queue.push_back(task_id);
            return Ok(());
        }

        // Deliver the response value to the task's destination register
        let r_dst = task.pending_r_dst as usize;
        match &response {
            HostResponse::Value(val) => {
                if let Some(frame) = task.call_stack.last_mut() {
                    if r_dst < frame.registers.len() {
                        frame.registers[r_dst] = val.clone();
                    }
                }
            }
            HostResponse::EntityHandle(eid) => {
                if let Some(frame) = task.call_stack.last_mut() {
                    if r_dst < frame.registers.len() {
                        frame.registers[r_dst] = Value::Entity(*eid);
                    }
                }
            }
            HostResponse::Confirmed => {
                // No value to deliver
            }
            HostResponse::Error(e) => {
                task.questions.failed = Some(format!("extern call failed: {e:?}"));
            }
            HostResponse::Entities(_) | HostResponse::EntityType(_) => {
                return Err(RuntimeError::ExecutionError(format!(
                    "{response:?} is no answer to this request"
                )));
            }
            HostResponse::Suspend => {
                // Suspend inside confirm() is nonsensical — treat as confirmed
            }
        }

        task.state = TaskState::Ready;
        task.pending_request = None;
        task.suspend_reason = None;
        self.scheduler.ready_queue.push_back(task_id);
        Ok(())
    }

    /// Resume a task that was suspended for debug (breakpoint or step).
    ///
    /// The DAP server calls this after the user issues a Continue, Step, or similar command.
    /// For normal debug suspensions, clears `suspend_reason` and puts the task back in the
    /// ready queue. For `CrashPending` suspensions, performs the deferred crash unwind
    /// (executes defers, sets Cancelled, stores CrashInfo) instead of re-queuing.
    pub fn resume_debug(&mut self, task_id: TaskId) -> Result<(), crate::error::RuntimeError> {
        let task = self.scheduler.tasks.get_mut(&task_id).ok_or_else(|| {
            crate::error::RuntimeError::ExecutionError(format!(
                "no task found with id {:?}",
                task_id
            ))
        })?;

        if task.state != TaskState::Suspended {
            return Err(crate::error::RuntimeError::ExecutionError(format!(
                "task {:?} is not suspended (state: {:?})",
                task_id, task.state
            )));
        }

        // Check if this is a deferred crash — if so, execute the crash unwind now
        // instead of resuming normal execution.
        if let Some(SuspendReason::CrashPending { message }) = task.suspend_reason.take() {
            self.scheduler.crash_now(
                task_id,
                message,
                &self.domain.modules,
                self.user_module_idx,
                &self.dispatch_table,
                self.heap.as_mut(),
                &mut self.host,
                &mut self.next_request_id,
                &mut self.reflection,
            );
            self.scheduler.drop_forgotten();
            return Ok(());
        }

        // Normal resume path (breakpoint/step): put task back in the ready queue.
        task.state = TaskState::Ready;
        task.suspend_reason = None;
        self.scheduler.ready_queue.push_back(task_id);
        Ok(())
    }

    /// Spawn a new task that will begin executing at the given method index.
    pub fn spawn_task(
        &mut self,
        method_idx: usize,
        args: Vec<Value>,
    ) -> Result<TaskId, RuntimeError> {
        let user_module = &self.domain.modules[self.user_module_idx];
        if method_idx >= user_module.decoded_bodies.len() {
            return Err(RuntimeError::ExecutionError(format!(
                "method index {} out of range",
                method_idx
            )));
        }
        let task_id = self
            .scheduler
            .create_task(method_idx, args, None, user_module);
        Ok(task_id)
    }

    /// The host does not ask for this task any more, which it has started with `spawn_task`
    /// or `fire_event`.
    ///
    /// Without this, the runtime keeps for ever how the task has ended, since the host can
    /// ask for it at any time, and so does each saved state. A task that is done goes away
    /// at once. One that is not done runs as before, and goes away when it ends. From then
    /// on `task_state`, `return_value` and `crash_info` are `None` for it, and the garbage
    /// collection takes what it has returned.
    ///
    /// `false`, and nothing happens, if the host has started no such task, or it is gone.
    /// The tasks that a script starts are for the script.
    pub fn forget_task(&mut self, task_id: TaskId) -> bool {
        let task = self.scheduler.tasks.get_mut(&task_id);
        let Some(task) = task.filter(|task| task.parent_id.is_none() && !task.is_finalizer) else {
            return false;
        };
        if !task.forgotten {
            task.forgotten = true;
            self.scheduler.forgotten.push(task_id);
            self.scheduler.drop_forgotten();
        }
        true
    }

    /// Fire a lifecycle event of an entity for the host: `interact`, `create` or `destroy`.
    ///
    /// The hook of the entity's type runs in a new task from the next tick on. Without
    /// such a hook there is no task. After `destroy` the entity is gone: at once if it has
    /// no hook, otherwise when the task ends, however it ends. The host is not asked to
    /// destroy it, since it says so itself.
    pub fn fire_event(
        &mut self,
        entity: EntityId,
        event: HookKind,
        args: Vec<Value>,
    ) -> Result<Option<TaskId>, RuntimeError> {
        if !matches!(
            event,
            HookKind::Interact | HookKind::Create | HookKind::Destroy
        ) {
            let event = event.event_name();
            let message = format!("the host cannot fire the event `{event}` of an entity");
            return Err(RuntimeError::ExecutionError(message));
        }
        let entity_type = self.type_for_event(entity)?;
        let hook = entity_type.as_ref().and_then(|entity_type| {
            let module = &self.domain.modules[entity_type.module_idx].module;
            let method_idx = module.type_hook_index(entity_type.type_def_idx, event)?;
            Some((entity_type.module_idx, method_idx))
        });
        if let Some((module_idx, method_idx)) = hook {
            let method = &self.domain.modules[module_idx].module.method_defs[method_idx];
            let expected = (method.param_count as usize).saturating_sub(1);
            if args.len() != expected {
                return Err(RuntimeError::ExecutionError(format!(
                    "`on {}` takes {expected} values, but got {}",
                    event.event_name(),
                    args.len()
                )));
            }
        }

        let registry = &mut self.scheduler.entity_registry;
        if event == HookKind::Destroy {
            let finalizes = finalize_hook(entity_type.as_ref(), &self.domain.modules).is_some();
            registry.begin_destroy(entity, entity_type, finalizes);
        }
        let Some((module_idx, method_idx)) = hook else {
            if event == HookKind::Destroy {
                registry.end(entity);
            }
            return Ok(None);
        };
        let mut values = vec![Value::Entity(entity)];
        values.extend(args);
        let module = &self.domain.modules[module_idx];
        let task_id = self.scheduler.create_task(method_idx, values, None, module);
        self.set_module(task_id, module_idx);
        if event == HookKind::Destroy
            && let Some(task) = self.scheduler.tasks.get_mut(&task_id)
        {
            task.destroys = Some(entity);
        }
        Ok(Some(task_id))
    }

    /// The type of an entity that the host has an event for. It must live, and the host
    /// has to know its type at once.
    fn type_for_event(&mut self, entity: EntityId) -> Result<Option<EntityType>, RuntimeError> {
        let registry = &self.scheduler.entity_registry;
        let error = |message| RuntimeError::ExecutionError(message);
        match registry.state(entity) {
            Some(EntityState::Alive) => Ok(registry.entity_type(entity).cloned()),
            Some(_) => Err(error(format!("entity {} is not alive", entity.index))),
            None => {
                let id = RequestId(self.next_request_id);
                self.next_request_id += 1;
                let request = HostRequest::EntityTypeOf {
                    task_id: None,
                    entity,
                };
                let answer = self.host.on_request(id, &request);
                type_of_answer(entity, answer, &self.domain.modules).map_err(error)
            }
        }
    }

    /// A new task runs a method of this module, not of the one of the user.
    pub(crate) fn set_module(&mut self, task_id: TaskId, module_idx: usize) {
        if let Some(task) = self.scheduler.tasks.get_mut(&task_id) {
            task.call_stack[0].module_idx = Some(module_idx);
        }
    }

    /// Get the current state of a task.
    pub fn task_state(&self, task_id: TaskId) -> Option<TaskState> {
        self.scheduler.task_state(task_id)
    }

    /// Snapshot every host request currently suspending a task.
    ///
    /// Unlike [`TickResult::TasksSuspended`], this also reports requests while other tasks
    /// remain ready and a tick reports [`TickResult::ExecutionLimitReached`].
    pub fn pending_requests(&self) -> Vec<PendingRequest> {
        self.scheduler
            .tasks
            .values()
            .filter_map(|task| {
                if task.state != TaskState::Suspended {
                    return None;
                }
                task.pending_request
                    .as_ref()
                    .map(|(request_id, request)| PendingRequest {
                        task_id: task.id,
                        request_id: *request_id,
                        request: request.clone(),
                    })
            })
            .collect()
    }

    /// Read a register value from a task's top call frame.
    pub fn register_value(&self, task_id: TaskId, reg: u16) -> Option<Value> {
        self.scheduler.tasks.get(&task_id).and_then(|t| {
            t.call_stack
                .last()
                .and_then(|f| f.registers.get(reg as usize).cloned())
        })
    }

    /// Get the call stack depth of a task.
    pub fn call_depth(&self, task_id: TaskId) -> Option<usize> {
        self.scheduler
            .tasks
            .get(&task_id)
            .map(|t| t.call_stack.len())
    }

    /// Get the return value of a completed task.
    pub fn return_value(&self, task_id: TaskId) -> Option<Value> {
        self.scheduler
            .tasks
            .get(&task_id)
            .and_then(|t| t.return_value.clone())
    }

    /// Run a specific task within the given budget.
    pub fn run_task(&mut self, task_id: TaskId, limit: ExecutionLimit) -> TickResult {
        let per_task_limit = match limit {
            ExecutionLimit::Instructions(n) => n,
            ExecutionLimit::None => 0,
        };

        // Move the task to the front of the ready queue if it's ready
        let task_state = self.scheduler.task_state(task_id);
        if task_state != Some(TaskState::Ready) {
            return TickResult::Empty;
        }

        // Remove from wherever it is in the queue and put at front
        self.scheduler.ready_queue.retain(|id| *id != task_id);
        self.scheduler.ready_queue.push_front(task_id);

        // Run just this task
        self.scheduler.run_one_task(
            &self.domain.modules,
            self.user_module_idx,
            &self.dispatch_table,
            self.heap.as_mut(),
            &mut self.host,
            per_task_limit,
            &mut self.next_request_id,
            &mut self.reflection,
        );

        self.scheduler.drop_forgotten();
        self.classify_tick_result(true)
    }

    /// Run a method to completion synchronously, ignoring execution limits.
    /// Returns the return value on success, or CrashInfo on crash.
    ///
    /// The task is forgotten then. To use a text, an array or an object in the result after
    /// the next `collect_garbage`, the host has to name it in `RuntimeHost::held_values`.
    pub fn call_sync(&mut self, method_idx: usize, args: Vec<Value>) -> Result<Value, CrashInfo> {
        let user_module = &self.domain.modules[self.user_module_idx];
        if method_idx >= user_module.decoded_bodies.len() {
            return Err(CrashInfo {
                message: format!("method index {} out of range", method_idx),
                stack_trace: vec![],
            });
        }

        let task_id = self
            .scheduler
            .create_task(method_idx, args, None, user_module);

        // Run until completion (no limit)
        loop {
            // Move task to front of ready queue
            self.scheduler.ready_queue.retain(|id| *id != task_id);
            if self.scheduler.task_state(task_id) == Some(TaskState::Ready) {
                self.scheduler.ready_queue.push_front(task_id);
            }

            let result = self.scheduler.run_one_task(
                &self.domain.modules,
                self.user_module_idx,
                &self.dispatch_table,
                self.heap.as_mut(),
                &mut self.host,
                0, // no limit
                &mut self.next_request_id,
                &mut self.reflection,
            );

            match self.scheduler.task_state(task_id) {
                Some(TaskState::Completed) => {
                    let ret = self
                        .scheduler
                        .tasks
                        .get(&task_id)
                        .and_then(|t| t.return_value.clone())
                        .unwrap_or(Value::Void);
                    self.forget_task(task_id);
                    return Ok(ret);
                }
                Some(TaskState::Cancelled) => {
                    let crash = self
                        .scheduler
                        .tasks
                        .get(&task_id)
                        .and_then(|t| t.crash_info.clone())
                        .unwrap_or(CrashInfo {
                            message: "task cancelled".into(),
                            stack_trace: vec![],
                        });
                    self.forget_task(task_id);
                    return Err(crash);
                }
                _ => {
                    // If run_one_task returned None, the task isn't in the ready queue
                    if result.is_none() {
                        return Err(CrashInfo {
                            message: "task could not be scheduled".into(),
                            stack_trace: vec![],
                        });
                    }
                }
            }
        }
    }

    /// Get a reference to the heap (for testing/inspection).
    pub fn heap(&self) -> &dyn GcHeap {
        self.heap.as_ref()
    }

    /// Get a mutable reference to the heap.
    pub fn heap_mut(&mut self) -> &mut dyn GcHeap {
        self.heap.as_mut()
    }

    /// Get a reference to the entity registry.
    pub fn entity_registry(&self) -> &EntityRegistry {
        &self.scheduler.entity_registry
    }

    /// Trigger garbage collection. Host-controlled, Manual mode (GC-04).
    ///
    /// Collects roots from all task registers, globals, and entity data_refs.
    /// Calls `heap.collect(roots)`, reports stats via `host.on_gc_complete()`,
    /// and starts a task for every object with an `on finalize` hook that nothing reaches
    /// any more, and for every destroyed entity with one. The hooks run in the next ticks.
    pub fn collect_garbage(&mut self) -> GcStats {
        let tasks = &self.scheduler.tasks;
        let is_done = |task| {
            let task: Option<&crate::task::Task> = tasks.get(&task);
            task.is_none_or(|task| {
                matches!(task.state, TaskState::Completed | TaskState::Cancelled)
            })
        };
        self.scheduler.entity_registry.drop_finalized(is_done);

        let roots = self.collect_roots();
        let stats = self.heap.collect(&roots);

        // Report to host
        self.host.on_gc_complete(&stats);

        // The registers of the tasks keep the objects until their hooks are done.
        for object in self.heap.drain_finalization_queue() {
            let Ok(HeapObject::Struct { type_key, .. }) = self.heap.get_object(object) else {
                continue;
            };
            let (module_idx, type_idx) = ((type_key >> 16) as usize, (type_key & 0xFFFF) as usize);
            let module = self.domain.modules.get(module_idx);
            let Some(module) = module else { continue };
            if let Some(Some(method_idx)) = module.finalize_hooks.get(type_idx) {
                let value = Value::Ref(object);
                let task = self
                    .scheduler
                    .schedule_finalizer(*method_idx, value, module);
                self.set_module(task, module_idx);
            }
        }
        // A script cannot reach a destroyed entity, even if it still has the handle.
        for (entity, entity_type) in self.scheduler.entity_registry.to_finalize() {
            let hook = finalize_hook(Some(&entity_type), &self.domain.modules);
            let Some((module_idx, method_idx)) = hook else {
                continue;
            };
            let module = &self.domain.modules[module_idx];
            let value = Value::Entity(entity);
            let task_id = self.scheduler.schedule_finalizer(method_idx, value, module);
            self.set_module(task_id, module_idx);
            if let Some(task) = self.scheduler.tasks.get_mut(&task_id) {
                task.finalizes = Some(entity);
            }
            self.scheduler
                .entity_registry
                .begin_finalize(entity, task_id);
        }

        stats
    }

    /// Collect all heap references that are roots for GC.
    fn collect_roots(&self) -> Vec<HeapRef> {
        use crate::gc::collect_value_refs;
        let mut roots = Vec::new();

        // What the tasks have, also the results of those that are done
        for task in self.scheduler.tasks.values() {
            task.for_each_value(|value| collect_value_refs(value, &mut roots));
        }

        // Globals
        for module_globals in &self.scheduler.globals.values {
            for global in module_globals {
                collect_value_refs(global, &mut roots);
            }
        }

        // What the host keeps, such as the fields of components
        for value in self.host.held_values() {
            collect_value_refs(&value, &mut roots);
        }

        // The script fields of all entities, also while they are made or destroyed
        roots.extend(self.scheduler.entity_registry.field_roots());

        // Reflection index: cached Type/FieldInfo/MethodInfo/etc. heap objects are permanent roots
        self.reflection.collect_roots(&mut roots);

        roots
    }

    /// Get the crash info for a crashed/cancelled task.
    pub fn crash_info(&self, task_id: TaskId) -> Option<&CrashInfo> {
        self.scheduler
            .tasks
            .get(&task_id)
            .and_then(|t| t.crash_info.as_ref())
    }

    /// Get the number of tasks in the scheduler.
    pub fn task_count(&self) -> usize {
        self.scheduler.tasks.len()
    }

    /// Get a reference to the host (for testing/inspection).
    pub fn host(&self) -> &H {
        &self.host
    }

    /// Get a mutable reference to the host.
    pub fn host_mut(&mut self) -> &mut H {
        &mut self.host
    }

    /// Get a reference to the dispatch table (for testing/inspection).
    pub fn dispatch_table(&self) -> &DispatchTable {
        &self.dispatch_table
    }

    /// Get a reference to the domain (for testing/inspection).
    pub fn domain(&self) -> &Domain {
        &self.domain
    }

    /// The user module index in the domain.
    pub fn user_module_idx(&self) -> usize {
        self.user_module_idx
    }

    /// Find a top-level method in the user module by name.
    ///
    /// Returns the method index suitable for `spawn_task()` or `call_sync()`.
    /// Returns `None` if no method with that name exists.
    pub fn find_method(&self, name: &str) -> Option<usize> {
        let module = &self.domain.modules[self.user_module_idx].module;
        for (idx, md) in module.method_defs.iter().enumerate() {
            if let Ok(md_name) = writ_module::heap::read_string(&module.string_heap, md.name) {
                if md_name == name {
                    return Some(idx);
                }
            }
        }
        None
    }

    /// Get the suspend reason for a task (used by the DAP server).
    ///
    /// Returns `None` if the task does not exist or has no suspend reason set.
    pub fn suspend_reason(&self, task_id: TaskId) -> Option<&SuspendReason> {
        self.scheduler
            .tasks
            .get(&task_id)
            .and_then(|t| t.suspend_reason.as_ref())
    }

    /// Get a snapshot of all call stack frames for a task (used by the DAP server).
    ///
    /// Returns domain-qualified frame locations ordered from bottom (oldest) to
    /// top (newest frame).
    /// Returns `None` if the task does not exist.
    pub fn call_stack_frames(&self, task_id: TaskId) -> Option<Vec<crate::frame::FrameLocation>> {
        self.scheduler.tasks.get(&task_id).map(|t| {
            t.call_stack
                .iter()
                .map(|f| crate::frame::FrameLocation {
                    module_idx: f.module_idx.unwrap_or(self.user_module_idx),
                    method_idx: f.method_idx,
                    pc: f.pc,
                })
                .collect()
        })
    }

    /// Like `call_stack_frames`, but `pc` is the instruction that each frame is at: the
    /// one that crashed, waits, or is run next, and in the callers the one that called.
    pub fn call_stack_instructions(
        &self,
        task_id: TaskId,
    ) -> Option<Vec<crate::frame::FrameLocation>> {
        let task = self.scheduler.tasks.get(&task_id)?;
        let mut frames = self.call_stack_frames(task_id)?;
        for (index, frame) in frames.iter_mut().enumerate() {
            frame.pc = crate::dispatch::instruction_of_frame(
                task,
                index,
                &self.domain.modules,
                self.user_module_idx,
                &self.scheduler.entity_registry,
            );
        }
        Some(frames)
    }

    /// Get a clone of all registers for a specific call frame of a task.
    ///
    /// `frame_index` 0 is the bottom (oldest) frame; `frame_index N-1` is the top (innermost).
    /// Returns `None` if the task does not exist or the frame index is out of range.
    pub fn frame_registers(&self, task_id: TaskId, frame_index: usize) -> Option<Vec<Value>> {
        self.scheduler
            .tasks
            .get(&task_id)
            .and_then(|t| t.call_stack.get(frame_index))
            .map(|f| f.registers.clone())
    }

    /// Return the IDs of all non-terminal tasks (Ready, Running, or Suspended).
    ///
    /// Excludes tasks in Completed or Cancelled states.
    pub fn all_task_ids(&self) -> Vec<TaskId> {
        self.scheduler
            .tasks
            .values()
            .filter(|t| !matches!(t.state, TaskState::Completed | TaskState::Cancelled))
            .map(|t| t.id)
            .collect()
    }

    /// Cancel a task and its entire subtree. Used by embedders to clean up
    /// app tasks on close (e.g., LePhone's WritBackend::on_close).
    pub fn cancel_app_tasks(&mut self, task_id: TaskId) {
        self.scheduler.cancel_task_tree(
            task_id,
            &self.domain.modules,
            self.user_module_idx,
            &self.dispatch_table,
            self.heap.as_mut(),
            &mut self.host,
            &mut self.next_request_id,
            &mut self.reflection,
        );
        self.scheduler.drop_forgotten();
    }

    /// Construct a Writ struct or class value by type name with field validation.
    ///
    /// Looks up `type_name` in the user module's type_defs, validates the provided
    /// `fields` slice against the type's expected field count and types, then
    /// allocates and returns a heap-backed Value.
    ///
    /// # Errors
    ///
    /// - `"type 'X' not found"` — no type with that name exists in the user module
    /// - `"type 'X' has N fields but M were provided"` — wrong field count (HOST-03)
    /// - `"field N of type 'X': type mismatch"` — field value incompatible with declared type (HOST-03)
    /// - `"type 'X' is not a struct or class"` — type is an enum
    pub fn construct_value(
        &mut self,
        type_name: &str,
        fields: Vec<Value>,
    ) -> Result<Value, String> {
        let user_module = &self.domain.modules[self.user_module_idx];
        let module = &user_module.module;

        // Step 1: Find the type by name
        let mut found_idx: Option<usize> = None;
        for (idx, td) in module.type_defs.iter().enumerate() {
            if let Ok(name) = writ_module::heap::read_string(&module.string_heap, td.name) {
                if name == type_name {
                    found_idx = Some(idx);
                    break;
                }
            }
        }

        let type_idx = found_idx.ok_or_else(|| format!("type '{}' not found", type_name))?;

        let type_def = &module.type_defs[type_idx];

        // Step 2: Check TypeDefKind — only Struct (0) is constructible.
        // Enum (1) is not supported. Entity (2) and Component (3) are treated as Struct.
        let kind = type_def.kind;
        if kind == 1 {
            return Err(format!("type '{}' is not a struct or class", type_name));
        }

        // Step 3: Compute field count using field_list idiom
        let field_start = type_def.field_list.saturating_sub(1) as usize;
        let field_end = if type_idx + 1 < module.type_defs.len() {
            module.type_defs[type_idx + 1].field_list.saturating_sub(1) as usize
        } else {
            module.field_defs.len()
        };
        let expected_count = field_end.saturating_sub(field_start);

        // Step 4: Validate field count
        if fields.len() != expected_count {
            return Err(format!(
                "type '{}' has {} fields but {} were provided",
                type_name,
                expected_count,
                fields.len()
            ));
        }

        // Step 5: Shallow type-kind validation per field
        for (i, field_val) in fields.iter().enumerate() {
            let field_idx = field_start + i;
            if field_idx < module.field_defs.len() {
                let field_def = &module.field_defs[field_idx];
                if let Ok(sig_bytes) =
                    writ_module::heap::read_blob(&module.blob_heap, field_def.type_sig)
                {
                    if !sig_bytes.is_empty() {
                        let expected_kind = sig_bytes[0];
                        let ok = match (expected_kind, field_val) {
                            (_, Value::Void) => true,        // Void accepted as uninitialized
                            (0x08, Value::Int(_)) => true,   // int32
                            (0x0D, Value::Float(_)) => true, // float64
                            (0x02, Value::Bool(_)) => true,  // bool
                            (0x0E, Value::Ref(_)) => true,   // string (heap ref)
                            (0x01, _) => true,               // void sig: accept anything
                            (_, Value::Ref(_)) => true,      // ref types: accept ref
                            _ => false,
                        };
                        if !ok {
                            return Err(format!(
                                "field {} of type '{}': type mismatch",
                                i, type_name
                            ));
                        }
                    }
                }
            }
        }

        // Step 6: Allocate on heap
        let heap = self.heap.as_mut();
        let obj_ref = heap.alloc_struct_initialized(type_idx as u32, None, fields);

        Ok(Value::Ref(obj_ref))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::CallFrame;
    use crate::host::NullHost;
    use crate::task::Task;
    use writ_module::module::MethodBody;
    use writ_module::signature::{TypeSignature, encode_method_signature};
    use writ_module::tables::TypeDefKind;
    use writ_module::{Instruction, MetadataToken, ModuleBuilder};

    fn make_runtime() -> Runtime<NullHost> {
        let module = ModuleBuilder::new("runtime-test").build();
        RuntimeBuilder::new(module).build().expect("build runtime")
    }

    fn method_body(instructions: &[Instruction], reg_count: usize) -> MethodBody {
        let mut code = Vec::new();
        for instruction in instructions {
            instruction.encode(&mut code).unwrap();
        }
        MethodBody {
            register_types: vec![0; reg_count],
            code,
            debug_locals: vec![],
            source_spans: vec![],
        }
    }

    #[test]
    fn library_method_uses_its_own_global_storage() {
        let int_type = writ_module::signature::encode_type_signature(&TypeSignature::Int).unwrap();
        let method_signature = encode_method_signature(&[], &TypeSignature::Int).unwrap();

        let mut library = ModuleBuilder::new("global-library");
        library.add_global_def("library_value", &int_type, 0, MetadataToken::NULL);
        let counter = library.add_type_def("Counter", "lib", TypeDefKind::Class, 0);
        library.add_type_method(
            counter,
            "set_and_get",
            &method_signature,
            0,
            2,
            method_body(
                &[
                    Instruction::LoadInt {
                        r_dst: 1,
                        value: 41,
                    },
                    Instruction::StoreGlobal {
                        global_idx: 0,
                        r_src: 1,
                    },
                    Instruction::LoadGlobal {
                        r_dst: 1,
                        global_idx: 0,
                    },
                    Instruction::Ret { r_src: 1 },
                ],
                2,
            ),
        );
        let library = library.build();

        let mut user = ModuleBuilder::new("global-user");
        user.add_global_def("user_value", &int_type, 0, MetadataToken::NULL);
        let library_ref = user.add_module_ref("global-library", "1.0.0");
        let counter_ref = user.add_type_ref(library_ref, "Counter", "lib");
        let method_ref = user.add_method_ref(counter_ref, "set_and_get", &method_signature);
        user.add_method(
            "main",
            &method_signature,
            0,
            4,
            method_body(
                &[
                    Instruction::LoadInt { r_dst: 0, value: 7 },
                    Instruction::StoreGlobal {
                        global_idx: 0,
                        r_src: 0,
                    },
                    Instruction::New {
                        r_dst: 0,
                        type_idx: counter_ref.0,
                        field_count: 0,
                        r_base: 0,
                    },
                    Instruction::Call {
                        r_dst: 1,
                        method_idx: method_ref.0,
                        r_base: 0,
                        argc: 1,
                    },
                    Instruction::LoadGlobal {
                        r_dst: 2,
                        global_idx: 0,
                    },
                    Instruction::AddI {
                        r_dst: 3,
                        r_a: 1,
                        r_b: 2,
                    },
                    Instruction::Ret { r_src: 3 },
                ],
                4,
            ),
        );

        let mut runtime = RuntimeBuilder::new(user.build())
            .with_library(library)
            .build()
            .unwrap();
        let task_id = runtime.spawn_task(0, vec![]).unwrap();
        runtime.tick(0.0, ExecutionLimit::None);

        assert_eq!(runtime.task_state(task_id), Some(TaskState::Completed));
        assert_eq!(runtime.return_value(task_id), Some(Value::Int(48)));
        assert_eq!(
            runtime.scheduler.globals.values[runtime.user_module_idx][0],
            Value::Int(7)
        );
    }

    /// Insert a task directly into the scheduler, bypassing method index checks.
    /// Returns the TaskId. The frame has `reg_count` registers initialized to Void,
    /// with optional arg placed in register 0.
    fn insert_task(rt: &mut Runtime<NullHost>, reg_count: usize, arg0: Option<Value>) -> TaskId {
        let id = TaskId::new(rt.scheduler.next_task_index, 0);
        rt.scheduler.next_task_index += 1;
        let mut frame = CallFrame::new(0, reg_count, 0);
        if let Some(v) = arg0 {
            frame.registers[0] = v;
        }
        let task = Task::new(id, frame);
        rt.scheduler.tasks.insert(id, task);
        rt.scheduler.ready_queue.push_back(id);
        id
    }

    #[test]
    fn test_frame_registers_returns_registers_for_frame0() {
        let mut rt = make_runtime();
        let task_id = insert_task(&mut rt, 4, Some(Value::Int(7)));
        let regs = rt.frame_registers(task_id, 0).expect("should have frame 0");
        assert_eq!(regs.len(), 4);
        assert_eq!(regs[0], Value::Int(7));
    }

    #[test]
    fn test_frame_registers_returns_none_for_out_of_range_index() {
        let mut rt = make_runtime();
        let task_id = insert_task(&mut rt, 2, None);
        // Frame 1 doesn't exist — call stack has only 1 frame
        let result = rt.frame_registers(task_id, 1);
        assert!(result.is_none());
    }

    #[test]
    fn test_frame_registers_returns_none_for_invalid_task_id() {
        let rt = make_runtime();
        let fake_id = TaskId::new(999, 999);
        assert!(rt.frame_registers(fake_id, 0).is_none());
    }

    #[test]
    fn test_all_task_ids_returns_spawned_task() {
        let mut rt = make_runtime();
        let task_id = insert_task(&mut rt, 1, None);
        let ids = rt.all_task_ids();
        assert!(ids.contains(&task_id));
    }

    #[test]
    fn test_all_task_ids_empty_when_no_tasks() {
        let rt = make_runtime();
        assert!(rt.all_task_ids().is_empty());
    }

    #[test]
    fn test_all_task_ids_excludes_completed_tasks() {
        let mut rt = make_runtime();
        let task_id = insert_task(&mut rt, 1, None);
        rt.scheduler.tasks.get_mut(&task_id).unwrap().state = TaskState::Completed;
        let ids = rt.all_task_ids();
        assert!(!ids.contains(&task_id));
    }

    #[test]
    fn test_all_task_ids_excludes_cancelled_tasks() {
        let mut rt = make_runtime();
        let task_id = insert_task(&mut rt, 1, None);
        rt.scheduler.tasks.get_mut(&task_id).unwrap().state = TaskState::Cancelled;
        let ids = rt.all_task_ids();
        assert!(!ids.contains(&task_id));
    }

    #[test]
    fn test_all_task_ids_includes_suspended_tasks() {
        let mut rt = make_runtime();
        let task_id = insert_task(&mut rt, 1, None);
        rt.scheduler.tasks.get_mut(&task_id).unwrap().state = TaskState::Suspended;
        let ids = rt.all_task_ids();
        assert!(ids.contains(&task_id));
    }
}
