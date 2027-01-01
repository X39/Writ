use rustc_hash::FxHashMap;
use std::collections::VecDeque;

use crate::dispatch::unwind::{self, Step, Surroundings};
use crate::dispatch::{DispatchTable, ExecutionResult, crash_info, execute_batch};
use crate::entity::EntityRegistry;
use crate::frame::{CallFrame, RegisterPool};
use crate::gc::GcHeap;
use crate::globals::Globals;
use crate::host::{LogLevel, RequestId, RuntimeHost};
use crate::loader::LoadedModule;
use crate::reflection::ReflectionIndex;
use crate::task::{SuspendReason, Task, TaskState};
use crate::value::{TaskId, Value, pack_task_id};

/// Task scheduler managing task lifecycle and execution.
pub struct Scheduler {
    pub(crate) tasks: FxHashMap<TaskId, Task>,
    pub(crate) ready_queue: VecDeque<TaskId>,
    /// The tasks that go away once they are done. All of them have `Task::forgotten`.
    pub(crate) forgotten: Vec<TaskId>,
    pub(crate) next_task_index: u32,
    pub(crate) globals: Globals,
    pub(crate) global_locks: FxHashMap<u32, TaskId>,
    /// Tasks waiting to join on another task. Maps target_task_id -> Vec<(waiting_task_id, r_dst)>.
    pub(crate) join_waiters: FxHashMap<TaskId, Vec<(TaskId, u16)>>,
    /// Entity registry for entity lifecycle management.
    pub(crate) entity_registry: EntityRegistry,
    /// Free-list pool for reusing register Vecs across call frames.
    pub(crate) pool: RegisterPool,
}

impl Scheduler {
    pub fn new() -> Self {
        Self {
            tasks: FxHashMap::default(),
            ready_queue: VecDeque::new(),
            forgotten: Vec::new(),
            next_task_index: 0,
            globals: Globals::default(),
            global_locks: FxHashMap::default(),
            join_waiters: FxHashMap::default(),
            entity_registry: EntityRegistry::new(),
            pool: RegisterPool::new(),
        }
    }

    /// Create a new task with an initial call frame for the given method.
    pub fn create_task(
        &mut self,
        method_idx: usize,
        args: Vec<Value>,
        parent_id: Option<TaskId>,
        module: &LoadedModule,
    ) -> TaskId {
        let id = TaskId::new(self.next_task_index, 0);
        self.next_task_index += 1;

        let reg_count = if method_idx < module.module.method_bodies.len() {
            module.module.method_bodies[method_idx].register_types.len()
        } else {
            args.len().max(1)
        };

        let mut frame = CallFrame::with_pool(&mut self.pool, method_idx, reg_count, 0);
        for (i, arg) in args.into_iter().enumerate() {
            if i < frame.registers.len() {
                frame.registers[i] = arg;
            }
        }

        let mut task = Task::new(id, frame);
        task.parent_id = parent_id;
        self.tasks.insert(id, task);
        self.ready_queue.push_back(id);
        id
    }

    /// Remove the tasks that are done and that the host has forgotten.
    pub(crate) fn drop_forgotten(&mut self) {
        let tasks = &mut self.tasks;
        self.forgotten.retain(|id| {
            let is_done = tasks.get(id).is_none_or(Task::is_done);
            if is_done {
                tasks.remove(id);
            }
            !is_done
        });
    }

    /// Run the next ready task until it completes, suspends, crashes, or hits the limit.
    #[allow(clippy::too_many_arguments)] // scheduler passes full execution context through to dispatch
    pub(crate) fn run_one_task(
        &mut self,
        modules: &[LoadedModule],
        current_module_idx: usize,
        dispatch_table: &DispatchTable,
        heap: &mut dyn GcHeap,
        host: &mut dyn RuntimeHost,
        limit: u64,
        next_request_id: &mut u32,
        reflection: &mut ReflectionIndex,
    ) -> Option<(TaskId, ExecutionResult)> {
        let task_id = self.ready_queue.pop_front()?;
        if !self.tasks.contains_key(&task_id) {
            return None;
        }
        let result = self.run_task(
            task_id,
            modules,
            current_module_idx,
            dispatch_table,
            heap,
            host,
            limit,
            next_request_id,
            reflection,
        );
        self.entity_registry.finalizing = None;
        Some((task_id, result))
    }

    /// Run a task until it completes, suspends, crashes, or hits the limit.
    #[allow(clippy::too_many_arguments)] // as above
    fn run_task(
        &mut self,
        task_id: TaskId,
        modules: &[LoadedModule],
        current_module_idx: usize,
        dispatch_table: &DispatchTable,
        heap: &mut dyn GcHeap,
        host: &mut dyn RuntimeHost,
        limit: u64,
        next_request_id: &mut u32,
        reflection: &mut ReflectionIndex,
    ) -> ExecutionResult {
        let task = self.tasks.get_mut(&task_id).unwrap();
        task.state = TaskState::Running;
        self.entity_registry.finalizing = task.finalizes;
        if task.waits_for_children {
            // All of them are done, and the task can end.
            let end = self.go_on(
                task_id,
                modules,
                current_module_idx,
                dispatch_table,
                heap,
                host,
                next_request_id,
                reflection,
            );
            if let Some(end) = end {
                return end;
            }
        }

        loop {
            let task = self.tasks.get_mut(&task_id).unwrap();
            let result = if let Some(error) = task.questions.failed.take() {
                ExecutionResult::Crash(error)
            } else {
                execute_batch(
                    task,
                    modules,
                    current_module_idx,
                    dispatch_table,
                    heap,
                    host,
                    &mut self.globals,
                    next_request_id,
                    &mut self.entity_registry,
                    &mut self.pool,
                    reflection,
                    limit,
                )
            };
            self.wake_for_singletons();

            match result {
                ExecutionResult::WaitForSingleton => {
                    self.tasks.get_mut(&task_id).unwrap().state = TaskState::Suspended;
                    return ExecutionResult::Suspended(RequestId(0));
                }
                ExecutionResult::Continue => continue,
                ExecutionResult::OutOfSteps => {
                    self.tasks.get_mut(&task_id).unwrap().state = TaskState::Suspended;
                    return ExecutionResult::OutOfSteps;
                }
                ExecutionResult::Completed(val) => {
                    return self.complete(task_id, val);
                }
                ExecutionResult::Suspended(req_id) => {
                    let task = self.tasks.get_mut(&task_id).unwrap();
                    task.state = TaskState::Suspended;
                    task.suspend_reason = Some(SuspendReason::HostRequest(req_id));
                    return ExecutionResult::Suspended(req_id);
                }
                ExecutionResult::DebugSuspend => {
                    // Task already has state=Suspended and suspend_reason set by dispatch.
                    // Stop executing this task — the DAP server will call resume_debug() to resume it.
                    return ExecutionResult::DebugSuspend;
                }
                ExecutionResult::Crash(msg) => {
                    // In debug mode, suspend BEFORE unwinding so the debugger can
                    // inspect the live call stack and registers at the crash point.
                    if host.debug_enabled() {
                        let task = self.tasks.get_mut(&task_id).unwrap();
                        task.state = TaskState::Suspended;
                        task.suspend_reason = Some(SuspendReason::CrashPending {
                            message: msg.clone(),
                        });
                        return ExecutionResult::DebugSuspend;
                    }

                    self.crash(
                        task_id,
                        msg,
                        modules,
                        current_module_idx,
                        dispatch_table,
                        heap,
                        host,
                        next_request_id,
                        reflection,
                    );
                    let end = self.go_on(
                        task_id,
                        modules,
                        current_module_idx,
                        dispatch_table,
                        heap,
                        host,
                        next_request_id,
                        reflection,
                    );
                    if let Some(end) = end {
                        return end;
                    }
                }
                ExecutionResult::LimitReached => {
                    let task = self.tasks.get_mut(&task_id).unwrap();
                    task.state = TaskState::Ready;
                    self.ready_queue.push_back(task_id);
                    return ExecutionResult::LimitReached;
                }
                ExecutionResult::DeferComplete => {
                    let end = self.go_on(
                        task_id,
                        modules,
                        current_module_idx,
                        dispatch_table,
                        heap,
                        host,
                        next_request_id,
                        reflection,
                    );
                    if let Some(end) = end {
                        return end;
                    }
                }

                // ── Concurrency results handled by scheduler ──
                ExecutionResult::SpawnChild {
                    r_dst,
                    module_idx,
                    method_idx,
                    args,
                } => {
                    let child_id =
                        self.create_task(method_idx, args, Some(task_id), &modules[module_idx]);
                    self.tasks
                        .get_mut(&child_id)
                        .and_then(|task| task.call_stack.last_mut())
                        .expect("new child task must have an initial frame")
                        .module_idx = Some(module_idx);
                    // Add child to parent's scoped_children and store result
                    if let Some(parent) = self.tasks.get_mut(&task_id) {
                        parent.scoped_children.push(child_id);
                        if let Some(frame) = parent.call_stack.last_mut() {
                            frame.registers[r_dst as usize] = pack_task_id(child_id);
                        }
                    }
                    continue;
                }
                ExecutionResult::JoinTask { r_dst, target } => {
                    // Check if target is already terminal
                    let target_info = self
                        .tasks
                        .get(&target)
                        .map(|t| (t.state, t.return_value.clone()));
                    match target_info {
                        Some((TaskState::Cancelled, _)) => {
                            let failed = self.no_value_of(target);
                            self.tasks.get_mut(&task_id).unwrap().questions.failed = Some(failed);
                            continue;
                        }
                        Some((TaskState::Completed, ret_val)) => {
                            let task = self.tasks.get_mut(&task_id).unwrap();
                            if let Some(frame) = task.call_stack.last_mut() {
                                frame.registers[r_dst as usize] = ret_val.unwrap_or(Value::Void);
                            }
                            continue;
                        }
                        Some(_) => {
                            // Target still running — suspend the joining task
                            let task = self.tasks.get_mut(&task_id).unwrap();
                            task.state = TaskState::Suspended;
                            self.join_waiters
                                .entry(target)
                                .or_default()
                                .push((task_id, r_dst));
                            return ExecutionResult::Suspended(crate::host::RequestId(0));
                        }
                        None => {
                            // Target doesn't exist — just return Void
                            let task = self.tasks.get_mut(&task_id).unwrap();
                            if let Some(frame) = task.call_stack.last_mut() {
                                frame.registers[r_dst as usize] = Value::Void;
                            }
                            continue;
                        }
                    }
                }
                ExecutionResult::CancelTask { target } => {
                    self.cancel_task_tree(
                        target,
                        modules,
                        current_module_idx,
                        dispatch_table,
                        heap,
                        host,
                        next_request_id,
                        reflection,
                    );
                    // The task may have cancelled itself, or a task that it belongs to.
                    let task = &self.tasks[&task_id];
                    match (task.state, &task.pending_request) {
                        (TaskState::Running, _) => continue,
                        (TaskState::Suspended, Some((id, _))) => {
                            return ExecutionResult::Suspended(*id);
                        }
                        _ => return ExecutionResult::Crash("task cancelled".into()),
                    }
                }
            }
        }
    }

    /// Whoever waited for an entity that another task made looks for it now.
    fn wake_for_singletons(&mut self) {
        for task_id in std::mem::take(&mut self.entity_registry.awake) {
            if let Some(task) = self.tasks.get_mut(&task_id) {
                task.state = TaskState::Ready;
                self.ready_queue.push_back(task_id);
            }
        }
    }

    /// A task has returned.
    fn complete(&mut self, task_id: TaskId, value: Value) -> ExecutionResult {
        let task = self.tasks.get_mut(&task_id).unwrap();
        task.state = TaskState::Completed;
        task.return_value = Some(value);
        if let Some(entity) = task.destroys.take() {
            self.entity_registry.end(entity);
        }
        // Wake any tasks waiting to JOIN this one
        self.wake_joiners(task_id, Some(value));
        self.wake_parent(task_id);
        ExecutionResult::Completed(value)
    }

    /// Something in a task crashed. If the crash is the end of the task, its children end
    /// first. `go_on` does the rest.
    #[allow(clippy::too_many_arguments)] // as above
    fn crash(
        &mut self,
        task_id: TaskId,
        message: String,
        modules: &[LoadedModule],
        root_module_idx: usize,
        dispatch_table: &DispatchTable,
        heap: &mut dyn GcHeap,
        host: &mut dyn RuntimeHost,
        next_request_id: &mut u32,
        reflection: &mut ReflectionIndex,
    ) {
        let task = self.tasks.get_mut(&task_id).unwrap();
        self.entity_registry.give_up_making(task_id);
        // Before anything is unwound, so that it shows where the task was.
        let registry = &self.entity_registry;
        let info = crash_info(task, message.clone(), modules, root_module_idx, registry);
        let mut around = Surroundings {
            modules,
            root_module_idx,
            host: &mut *host,
            next_request_id: &mut *next_request_id,
            entity_registry: &mut self.entity_registry,
            pool: &mut self.pool,
        };
        let ends = unwind::crash(task, &message, 0, &mut around);
        self.wake_for_singletons();
        if !ends {
            return;
        }
        let task = self.tasks.get_mut(&task_id).unwrap();
        task.crash_info = Some(info);
        for child_id in task.scoped_children.clone() {
            self.cancel_task_tree(
                child_id,
                modules,
                root_module_idx,
                dispatch_table,
                heap,
                host,
                next_request_id,
                reflection,
            );
        }
    }

    /// The next step of a task that ends a frame. Gives how the task ends, if it does, or
    /// that it waits for its children to end.
    #[allow(clippy::too_many_arguments)] // as above
    fn go_on(
        &mut self,
        task_id: TaskId,
        modules: &[LoadedModule],
        root_module_idx: usize,
        dispatch_table: &DispatchTable,
        heap: &mut dyn GcHeap,
        host: &mut dyn RuntimeHost,
        next_request_id: &mut u32,
        reflection: &mut ReflectionIndex,
    ) -> Option<ExecutionResult> {
        loop {
            let task = self.tasks.get_mut(&task_id)?;
            task.waits_for_children = false;
            let mut around = Surroundings {
                modules,
                root_module_idx,
                host: &mut *host,
                next_request_id: &mut *next_request_id,
                entity_registry: &mut self.entity_registry,
                pool: &mut self.pool,
            };
            match unwind::go_on(task, 0, &mut around) {
                Step::Run => return None,
                Step::Returned(value) => return Some(self.complete(task_id, value)),
                Step::Unwound if task.scoped_children.is_empty() => break,
                Step::Unwound | Step::HasChildren => {}
            }

            task.state = TaskState::Running;
            for child_id in task.scoped_children.clone() {
                self.cancel_task_tree(
                    child_id,
                    modules,
                    root_module_idx,
                    dispatch_table,
                    heap,
                    host,
                    next_request_id,
                    reflection,
                );
            }
            let children = self.living_children(task_id);
            let task = self.tasks.get_mut(&task_id)?;
            if task.state != TaskState::Running {
                // A handler of a child has cancelled this task, which has done the rest.
                return Some(ExecutionResult::Suspended(RequestId(0)));
            }
            let waits = !children.is_empty();
            task.scoped_children = children;
            if waits {
                task.state = TaskState::Suspended;
                task.waits_for_children = true;
                return Some(ExecutionResult::Suspended(RequestId(0)));
            }
        }

        let task = self.tasks.get_mut(&task_id)?;
        task.state = TaskState::Cancelled;
        if let Some(entity) = task.destroys.take() {
            self.entity_registry.end(entity);
        }
        let message = task.crash_info.as_ref().map(|info| info.message.clone());
        let message = message.unwrap_or_default();
        let (level, end) = match task.cancelled {
            true => (LogLevel::Debug, "ended: "),
            false => (LogLevel::Error, "crashed: "),
        };
        host.on_log(level, &format!("task {} {end}{message}", task.id.index));
        for global_idx in std::mem::take(&mut task.atomic_locks) {
            self.global_locks.remove(&global_idx);
        }
        // Wake any tasks waiting to JOIN this one
        self.wake_joiners(task_id, None);
        self.wake_parent(task_id);
        Some(ExecutionResult::Crash(message))
    }

    fn living_children(&self, task_id: TaskId) -> Vec<TaskId> {
        let children = &self.tasks[&task_id].scoped_children;
        let is_done = |child| {
            matches!(
                self.task_state(child),
                None | Some(TaskState::Completed | TaskState::Cancelled)
            )
        };
        children
            .iter()
            .copied()
            .filter(|&child| !is_done(child))
            .collect()
    }

    /// A task has ended. Its parent may wait for that to end itself.
    fn wake_parent(&mut self, task_id: TaskId) {
        let Some(parent_id) = self.tasks[&task_id].parent_id else {
            return;
        };
        let waits = self.tasks.get(&parent_id);
        if waits.is_some_and(|parent| parent.waits_for_children)
            && self.living_children(parent_id).is_empty()
        {
            self.tasks.get_mut(&parent_id).unwrap().state = TaskState::Ready;
            self.ready_queue.push_back(parent_id);
        }
    }

    /// End a crashed or cancelled task now, as far as its handlers do not have to wait.
    #[allow(clippy::too_many_arguments)] // as above
    fn unwind_now(
        &mut self,
        task_id: TaskId,
        modules: &[LoadedModule],
        root_module_idx: usize,
        dispatch_table: &DispatchTable,
        heap: &mut dyn GcHeap,
        host: &mut dyn RuntimeHost,
        next_request_id: &mut u32,
        reflection: &mut ReflectionIndex,
    ) {
        self.ready_queue.retain(|id| *id != task_id);
        for waiters in self.join_waiters.values_mut() {
            waiters.retain(|(waiter, _)| *waiter != task_id);
        }
        let end = self.go_on(
            task_id,
            modules,
            root_module_idx,
            dispatch_table,
            heap,
            host,
            next_request_id,
            reflection,
        );
        if end.is_none() {
            self.run_task(
                task_id,
                modules,
                root_module_idx,
                dispatch_table,
                heap,
                host,
                0,
                next_request_id,
                reflection,
            );
        }
    }

    /// The debugger has shown a crash, and the task ends.
    #[allow(clippy::too_many_arguments)] // as above
    pub(crate) fn crash_now(
        &mut self,
        task_id: TaskId,
        message: String,
        modules: &[LoadedModule],
        root_module_idx: usize,
        dispatch_table: &DispatchTable,
        heap: &mut dyn GcHeap,
        host: &mut dyn RuntimeHost,
        next_request_id: &mut u32,
        reflection: &mut ReflectionIndex,
    ) {
        self.crash(
            task_id,
            message,
            modules,
            root_module_idx,
            dispatch_table,
            heap,
            host,
            next_request_id,
            reflection,
        );
        self.unwind_now(
            task_id,
            modules,
            root_module_idx,
            dispatch_table,
            heap,
            host,
            next_request_id,
            reflection,
        );
    }

    /// Cancel a task and all its scoped children recursively.
    /// Executes defer handlers at each frame level during unwinding.
    #[allow(clippy::too_many_arguments)] // cancellation requires full context for defer handler execution
    pub(crate) fn cancel_task_tree(
        &mut self,
        task_id: TaskId,
        modules: &[LoadedModule],
        current_module_idx: usize,
        dispatch_table: &DispatchTable,
        heap: &mut dyn GcHeap,
        host: &mut dyn RuntimeHost,
        next_request_id: &mut u32,
        reflection: &mut crate::reflection::ReflectionIndex,
    ) {
        // The children of a task end before it. There can be very many generations.
        let mut open = vec![task_id];
        let mut order = vec![];
        while let Some(task_id) = open.pop() {
            order.push(task_id);
            let children = self.tasks.get(&task_id).map(|task| &task.scoped_children);
            open.extend(children.into_iter().flatten());
        }
        for task_id in order.into_iter().rev() {
            self.cancel_task(
                task_id,
                modules,
                current_module_idx,
                dispatch_table,
                heap,
                host,
                next_request_id,
                reflection,
            );
        }
    }

    /// Cancel a task whose children have ended or are about to.
    #[allow(clippy::too_many_arguments)] // as above
    fn cancel_task(
        &mut self,
        task_id: TaskId,
        modules: &[LoadedModule],
        current_module_idx: usize,
        dispatch_table: &DispatchTable,
        heap: &mut dyn GcHeap,
        host: &mut dyn RuntimeHost,
        next_request_id: &mut u32,
        reflection: &mut crate::reflection::ReflectionIndex,
    ) {
        {
            let task = match self.tasks.get_mut(&task_id) {
                Some(t) => t,
                None => return,
            };

            if matches!(task.state, TaskState::Completed | TaskState::Cancelled) {
                return; // Already terminal
            }

            if task.crash_info.is_some() {
                return; // It ends already, and one of its handlers waits
            }

            self.entity_registry.give_up_making(task_id);
            let registry = &self.entity_registry;
            let message = "task cancelled".to_string();
            let info = crash_info(task, message, modules, current_module_idx, registry);
            task.crash_info = Some(info);
            task.cancelled = true;
            task.questions.failed = None;
            let mut around = Surroundings {
                modules,
                root_module_idx: current_module_idx,
                host: &mut *host,
                next_request_id: &mut *next_request_id,
                entity_registry: &mut self.entity_registry,
                pool: &mut self.pool,
            };
            unwind::cancel(task, &mut around);
        }
        self.wake_for_singletons();

        self.unwind_now(
            task_id,
            modules,
            current_module_idx,
            dispatch_table,
            heap,
            host,
            next_request_id,
            reflection,
        );
    }

    /// Wake all tasks waiting to JOIN the given task.
    pub(crate) fn wake_joiners(&mut self, target_id: TaskId, return_value: Option<Value>) {
        let failed = return_value.is_none().then(|| self.no_value_of(target_id));
        if let Some(waiters) = self.join_waiters.remove(&target_id) {
            for (waiter_id, r_dst) in waiters {
                if let Some(waiter) = self.tasks.get_mut(&waiter_id)
                    && waiter.state == TaskState::Suspended
                {
                    waiter.state = TaskState::Ready;
                    waiter.pending_request = None;
                    waiter.questions.failed = failed.clone();
                    if let Some(frame) = waiter.call_stack.last_mut() {
                        frame.registers[r_dst as usize] =
                            return_value.clone().unwrap_or(Value::Void);
                    }
                    self.ready_queue.push_back(waiter_id);
                }
            }
        }
    }

    /// Why a task that ended without a value cannot be joined.
    fn no_value_of(&self, task_id: TaskId) -> String {
        let crash = self
            .tasks
            .get(&task_id)
            .and_then(|task| task.crash_info.as_ref());
        let why = crash.map_or("task cancelled", |crash| crash.message.as_str());
        format!("the joined task has no value: {why}")
    }

    /// Get the state of a task.
    pub fn task_state(&self, task_id: TaskId) -> Option<TaskState> {
        self.tasks.get(&task_id).map(|t| t.state)
    }

    /// Schedule a finalizer task for the given method with a self argument.
    ///
    /// The task is a runtime-owned root task and runs the on_finalize hook.
    pub fn schedule_finalizer(
        &mut self,
        method_idx: usize,
        self_arg: Value,
        module: &LoadedModule,
    ) -> TaskId {
        let id = self.create_task(method_idx, vec![self_arg], None, module);
        if let Some(task) = self.tasks.get_mut(&id) {
            task.is_finalizer = true;
        }
        id
    }
}

impl Default for Scheduler {
    fn default() -> Self {
        Self::new()
    }
}
