//! The end of a frame: by a return, a tail call, a crash or a cancellation.
//!
//! First the `defer` handlers of the frame run, the last one first. They are code of the
//! same frame and run like all other code, so they can call functions, wait for the host,
//! and start and cancel tasks. `CallFrame::ending` says what happens after them. Whenever a
//! handler is done, whether at its end or by a crash, `go_on` finds the next step.

use crate::entity::EntityRegistry;
use crate::frame::{CallFrame, Ending, RegisterPool};
use crate::host::{HostRequest, LogLevel, RequestId, RuntimeHost};
use crate::loader::LoadedModule;
use crate::task::{Task, TaskState};
use crate::value::Value;

use super::entities::{HOOK_RETURN_SINK, INITIAL_VALUE_SINK};
use super::{ExecContext, ExecutionResult, entity_in_destruction, log_hook_crash};

/// What the end of frames needs besides the task.
pub(crate) struct Surroundings<'a> {
    pub modules: &'a [LoadedModule],
    pub root_module_idx: usize,
    pub host: &'a mut dyn RuntimeHost,
    pub next_request_id: &'a mut u32,
    pub entity_registry: &'a mut EntityRegistry,
    pub pool: &'a mut RegisterPool,
}

pub(crate) enum Step {
    /// The task has code to run.
    Run,
    /// The outermost frame has returned.
    Returned(Value),
    /// The outermost frame would return or make a transition, but the task has children,
    /// which end first.
    HasChildren,
    /// The crash has ended all frames down to the floor.
    Unwound,
}

/// RET and RET_VOID.
#[inline]
pub(super) fn exec_ret(ctx: &mut ExecContext<'_>, value: Value) -> ExecutionResult {
    let ends_children = ends_children(ctx.task);
    let frame = ctx.task.call_stack.last_mut().unwrap();
    if ends_children || !frame.defer_stack.is_empty() {
        frame.ending = Some(Ending::Return(value));
        return ExecutionResult::DeferComplete;
    }
    match leave(ctx.task, value, ctx.current_module_idx, ctx.host, ctx.pool) {
        Step::Returned(value) => ExecutionResult::Completed(value),
        _ => ExecutionResult::Continue,
    }
}

/// Whether the end of the current frame is an end of the task, which its children do not
/// outlive.
#[inline]
pub(super) fn ends_children(task: &Task) -> bool {
    task.call_stack.len() == 1 && !task.scoped_children.is_empty()
}

/// Remove a frame and give its value to the caller.
#[inline]
fn leave(
    task: &mut Task,
    value: Value,
    root_module_idx: usize,
    host: &mut dyn RuntimeHost,
    pool: &mut RegisterPool,
) -> Step {
    let frame = task.call_stack.pop().expect("a frame returns");
    if host.debug_enabled() {
        let module_idx = frame.module_idx.unwrap_or(root_module_idx);
        host.on_function_exit(task.id, module_idx, frame.method_idx as u32);
    }
    let return_register = frame.return_register;
    pool.release(frame.registers);
    let Some(caller) = task.call_stack.last_mut() else {
        task.state = TaskState::Completed;
        task.return_value = Some(value);
        return Step::Returned(value);
    };
    match return_register {
        // Lifecycle hooks do not return meaningful values.
        HOOK_RETURN_SINK => {}
        INITIAL_VALUE_SINK => caller.initial.push(value),
        register => caller.registers[register as usize] = value,
    }
    Step::Run
}

/// A handler is done, or a frame begins to end: find what comes next. Frames below the
/// floor are left alone.
pub(crate) fn go_on(task: &mut Task, floor: usize, around: &mut Surroundings<'_>) -> Step {
    while task.call_stack.len() > floor {
        let ends_children = ends_children(task);
        let frame = task.call_stack.last_mut().expect("there is a frame");
        // The entity that a crash kept from its end, now that the hook is gone.
        if let Some(entity) = frame.destroys.take() {
            around.entity_registry.end(entity);
            let id = RequestId(*around.next_request_id);
            *around.next_request_id += 1;
            let task_id = task.id;
            let request = HostRequest::DestroyEntity { task_id, entity };
            let _ = around.host.on_request(id, &request);
        }
        if let Some(handler) = frame.defer_stack.pop() {
            frame.pc = handler;
            frame.initial.clear();
            frame.ending.get_or_insert(Ending::Unwind);
            return Step::Run;
        }
        if ends_children && !matches!(frame.ending, Some(Ending::Unwind) | None) {
            return Step::HasChildren;
        }
        match frame.ending.take() {
            Some(Ending::Return(value)) => {
                return leave(
                    task,
                    value,
                    around.root_module_idx,
                    around.host,
                    around.pool,
                );
            }
            Some(Ending::TailCall {
                module_idx,
                method_idx,
                reg_count,
                args,
            }) => {
                replace(frame, module_idx, method_idx, reg_count, &args);
                return Step::Run;
            }
            Some(Ending::Unwind) | None => {
                let frame = task.call_stack.pop().expect("there is a frame");
                around.pool.release(frame.registers);
            }
        }
    }
    Step::Unwound
}

/// Another method takes the place of the one that a frame ran.
pub(super) fn replace(
    frame: &mut CallFrame,
    module_idx: usize,
    method_idx: usize,
    reg_count: usize,
    args: &[Value],
) {
    frame.module_idx = Some(module_idx);
    frame.method_idx = method_idx;
    frame.pc = 0;
    frame.registers.clear();
    frame.registers.resize(reg_count, Value::Void);
    frame.registers[..args.len()].copy_from_slice(args);
}

/// Something crashed in the frames above the floor. `go_on` does the rest.
///
/// In a handler that is no crash of the task: it ends the handler and what it called.
/// Gives whether it is one.
pub(crate) fn crash(
    task: &mut Task,
    message: &str,
    floor: usize,
    around: &mut Surroundings<'_>,
) -> bool {
    let above = &task.call_stack[floor..];
    let handler = above.iter().rposition(|frame| frame.ending.is_some());
    let first = floor + handler.unwrap_or(0);
    log_hook_crash(
        &task.call_stack[first..],
        message,
        around.modules,
        around.root_module_idx,
        around.host,
    );
    interrupt(task, first, around);
    if handler.is_some() {
        let message = format!("secondary crash in defer: {message}");
        around.host.on_log(LogLevel::Error, &message);
    }
    handler.is_none()
}

/// The task was cancelled, so it does not return from any function any more.
pub(crate) fn cancel(task: &mut Task, around: &mut Surroundings<'_>) {
    // The host already knows that it has to destroy this one.
    if let Some((_, HostRequest::DestroyEntity { entity, .. })) = task.pending_request
        && task.questions.waits
    {
        around.entity_registry.end(entity);
    }
    task.questions.waits = false;
    task.pending_request = None;
    task.suspend_reason = None;
    interrupt(task, 0, around);
    for frame in &mut task.call_stack {
        if frame.ending.is_some() {
            frame.ending = Some(Ending::Unwind);
        }
    }
}

/// An entity does not survive a crash of its `on destroy`.
fn interrupt(task: &mut Task, first: usize, around: &mut Surroundings<'_>) {
    for frame in &mut task.call_stack[first..] {
        let entity = entity_in_destruction(
            frame,
            around.modules,
            around.root_module_idx,
            around.entity_registry,
        );
        frame.destroys = frame.destroys.or(entity);
    }
}
