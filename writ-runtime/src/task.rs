use crate::error::CrashInfo;
use crate::frame::{CallFrame, Ending};
use crate::host::{HostRequest, HostResponse, RequestId};
use crate::value::{EntityId, TaskId, Value};

/// Task execution states per spec section 2.17.2.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskState {
    Ready,
    Running,
    Suspended,
    Completed,
    Cancelled,
}

/// Why a task was suspended. Enables the DAP server to distinguish
/// breakpoint pauses from host-request suspensions.
#[derive(Debug, Clone)]
pub enum SuspendReason {
    /// Suspended waiting for a host response (e.g., extern call, entity spawn).
    HostRequest(crate::host::RequestId),
    /// Suspended at a debug breakpoint.
    Breakpoint {
        module_idx: usize,
        method_idx: u32,
        pc: u32,
        line: u32,
        col: u16,
    },
    /// Suspended after a debug step completed.
    DebugStep {
        mode: crate::host::DebugAction,
        module_idx: usize,
        method_idx: u32,
        pc: u32,
        line: u32,
        col: u16,
    },
    /// Suspended before crash unwind so the debugger can inspect the live stack.
    /// On resume, the runtime will execute the full crash unwind (defers, cancellation).
    CrashPending { message: String },
}

/// What an instruction asked the host, and what it said.
#[derive(Debug, Default)]
pub(crate) struct Questions {
    /// Which run the answers belong to, by `Task::instructions_executed`.
    pub run: u64,
    pub answered: Vec<(HostRequest, HostResponse)>,
    /// The pending request is such a question: with its answer the instruction runs again.
    pub waits: bool,
    /// What the task waited for has failed: a call of the host, or the task that it joined.
    /// It crashes with this when it goes on.
    pub failed: Option<String>,
}

/// A cooperative task in the runtime scheduler.
///
/// Each task owns a call stack of frames, tracks its lifecycle state,
/// parent-child relationships for scoped cancellation, and execution metrics.
pub struct Task {
    pub id: TaskId,
    pub state: TaskState,
    pub call_stack: Vec<CallFrame>,
    pub parent_id: Option<TaskId>,
    pub scoped_children: Vec<TaskId>,
    pub pending_request: Option<(RequestId, HostRequest)>,
    /// Destination register for the pending request's return value.
    /// Set when a task suspends on a `HostResponse::Suspend`; used by `confirm()`
    /// to write the result into the correct register.
    pub pending_r_dst: u16,
    /// Why this task is currently suspended. Set when entering Suspended state,
    /// cleared when the task is resumed. Used by the DAP server to distinguish
    /// breakpoint pauses from host-request suspensions.
    pub suspend_reason: Option<SuspendReason>,
    pub return_value: Option<Value>,
    pub crash_info: Option<CrashInfo>,
    pub atomic_depth: u32,
    pub instructions_executed: u64,
    pub suspend_count: u32,
    pub atomic_locks: Vec<u32>,
    /// A script, the host or the end of the parent ends the task. That is no crash.
    pub(crate) cancelled: bool,
    /// The task is at its end, but handlers of its children still run.
    pub(crate) waits_for_children: bool,
    /// The entity that is gone once this task ends, because the task runs its
    /// `on destroy` for the host.
    pub destroys: Option<EntityId>,
    /// The destroyed entity whose `on finalize` the task runs. It alone can still use the
    /// script fields of the entity.
    pub(crate) finalizes: Option<EntityId>,
    /// The task runs an `on finalize`, so nobody asks for it once it is done.
    pub(crate) is_finalizer: bool,
    /// The host does not ask how the task ends: see `Runtime::forget_task`.
    pub(crate) forgotten: bool,
    pub(crate) questions: Questions,
}

impl Task {
    /// Create a new task with the given ID and an initial call frame.
    pub fn new(id: TaskId, initial_frame: CallFrame) -> Self {
        Self {
            id,
            state: TaskState::Ready,
            call_stack: vec![initial_frame],
            parent_id: None,
            scoped_children: Vec::new(),
            pending_request: None,
            pending_r_dst: 0,
            return_value: None,
            crash_info: None,
            atomic_depth: 0,
            instructions_executed: 0,
            suspend_count: 0,
            atomic_locks: Vec::new(),
            destroys: None,
            finalizes: None,
            is_finalizer: false,
            forgotten: false,
            cancelled: false,
            waits_for_children: false,
            questions: Questions::default(),
            suspend_reason: None,
        }
    }

    /// The host has answered the question that the task waits with. The instruction that
    /// asked runs again and finds the answer.
    pub(crate) fn answer(&mut self, answer: HostResponse) {
        self.questions.waits = false;
        self.questions.run = self.instructions_executed + 1;
        if let Some((_, request)) = self.pending_request.take() {
            self.questions.answered.push((request, answer));
        }
        if let Some(frame) = self.call_stack.last_mut() {
            frame.pc -= 1;
        }
    }

    /// The answers that the instruction finds when it runs again.
    pub(crate) fn answers(&self) -> &[(HostRequest, HostResponse)] {
        match self.questions.waits || self.questions.run > self.instructions_executed {
            true => &self.questions.answered,
            false => &[],
        }
    }

    pub(crate) fn is_done(&self) -> bool {
        matches!(self.state, TaskState::Completed | TaskState::Cancelled)
    }

    /// Every value that the task still has.
    pub(crate) fn for_each_value(&self, mut found: impl FnMut(&Value)) {
        for frame in &self.call_stack {
            frame.registers.iter().for_each(&mut found);
            frame.initial.iter().for_each(&mut found);
            match &frame.ending {
                Some(Ending::Return(value)) => found(value),
                Some(Ending::TailCall { args, .. }) => args.iter().for_each(&mut found),
                Some(Ending::Unwind) | None => {}
            }
        }
        self.return_value.iter().for_each(&mut found);
        for (request, answer) in self.answers() {
            match request {
                HostRequest::EntitySpawn {
                    fields, components, ..
                } => {
                    fields.iter().for_each(&mut found);
                    let values = components.iter().flat_map(|one| &one.fields);
                    values.for_each(|(_, value)| found(value));
                }
                HostRequest::FieldWrite { value, .. } => found(value),
                _ => {}
            }
            if let HostResponse::Value(value) = answer {
                found(value);
            }
        }
    }

    /// Whether the task has to wait for an answer where it cannot wait, which ends the
    /// question.
    pub(crate) fn gives_up_question(&mut self) -> bool {
        let waits = std::mem::take(&mut self.questions.waits);
        if waits {
            self.pending_request = None;
        }
        waits
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::CallFrame;
    use crate::host::{DebugAction, RequestId};

    fn make_task() -> Task {
        let frame = CallFrame::new(0, 4, 0);
        Task::new(TaskId::new(0, 0), frame)
    }

    #[test]
    fn task_new_has_no_suspend_reason() {
        let task = make_task();
        assert!(task.suspend_reason.is_none());
    }

    #[test]
    fn suspend_reason_host_request_can_be_constructed() {
        let reason = SuspendReason::HostRequest(RequestId(5));
        match reason {
            SuspendReason::HostRequest(RequestId(5)) => {}
            _ => panic!("unexpected variant"),
        }
    }

    #[test]
    fn suspend_reason_breakpoint_can_be_constructed() {
        let reason = SuspendReason::Breakpoint {
            module_idx: 2,
            method_idx: 1,
            pc: 10,
            line: 5,
            col: 3,
        };
        match reason {
            SuspendReason::Breakpoint {
                module_idx: 2,
                method_idx: 1,
                pc: 10,
                line: 5,
                col: 3,
            } => {}
            _ => panic!("unexpected variant"),
        }
    }

    #[test]
    fn suspend_reason_debug_step_can_be_constructed() {
        let reason = SuspendReason::DebugStep {
            mode: DebugAction::StepOver,
            module_idx: 3,
            method_idx: 2,
            pc: 20,
            line: 8,
            col: 0,
        };
        match reason {
            SuspendReason::DebugStep {
                mode: DebugAction::StepOver,
                module_idx: 3,
                method_idx: 2,
                ..
            } => {}
            _ => panic!("unexpected variant"),
        }
    }

    #[test]
    fn suspend_reason_crash_pending_can_be_constructed() {
        let reason = SuspendReason::CrashPending {
            message: "unwrap on None".into(),
        };
        match reason {
            SuspendReason::CrashPending { ref message } if message == "unwrap on None" => {}
            _ => panic!("unexpected variant"),
        }
    }
}
