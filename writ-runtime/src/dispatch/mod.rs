pub(crate) use entities::{component_result, type_of_answer};
use rustc_hash::FxHashMap;
use writ_module::Instruction;
use writ_module::signature::TypeSignature;

use crate::entity::{EntityRegistry, EntityState};
use crate::frame::{CallFrame, RegisterPool};
use crate::gc::GcHeap;
use crate::host::{DebugAction, HostRequest, LogLevel, RequestId, RuntimeHost};
use crate::loader::LoadedModule;
use crate::reflection::ReflectionIndex;
use crate::task::{SuspendReason, Task, TaskState};
use crate::value::{EntityId, TaskId, Value};

mod arith;
mod calls;
mod concurrency;
mod entities;
mod helpers;
mod intrinsics;
mod objects;

// ──── Dispatch Table Types ────────────────────────────────────────────

/// Globally unique key for dispatch table lookup.
///
/// Encoded as `(type_key, contract_key, slot, type_args_hash)` where:
/// - `type_key = (module_idx << 16) | typedef_row_idx`
/// - `contract_key = (module_idx << 16) | contractdef_row_idx`
/// - `slot` is the method slot within the contract
/// - `type_args_hash` is a canonical legacy discriminator for TypeSpec shapes.
///   CALL_VIRT uses structural target/contract matching so hash collisions and
///   open generic parameters cannot select the wrong implementation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DispatchKey {
    pub type_key: u32,
    pub contract_key: u32,
    pub slot: u16,
    pub type_args_hash: u32,
}

/// Target of a virtual dispatch resolution.
#[derive(Debug, Clone, Copy)]
pub enum DispatchTarget {
    /// IL method body in a specific module.
    Method {
        module_idx: usize,
        method_idx: usize,
    },
    /// Runtime-provided native implementation.
    Intrinsic(IntrinsicId),
}

/// All intrinsic method implementations from spec section 2.18.5.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntrinsicId {
    // Int (13)
    IntAdd,
    IntSub,
    IntMul,
    IntDiv,
    IntMod,
    IntNeg,
    IntNot,
    IntEq,
    IntOrd,
    IntBitAnd,
    IntBitOr,
    IntIntoFloat,
    IntIntoString,
    // Float (10)
    FloatAdd,
    FloatSub,
    FloatMul,
    FloatDiv,
    FloatMod,
    FloatNeg,
    FloatEq,
    FloatOrd,
    FloatIntoInt,
    FloatIntoString,
    // Bool (3)
    BoolEq,
    BoolNot,
    BoolIntoString,
    // String (9)
    StringAdd,
    StringEq,
    StringOrd,
    StringIndexChar,
    StringIndexRange,
    StringIntoString,
    StringIntoInt,
    StringIntoFloat,
    StringIntoBool,
    // Array (4)
    ArrayIndex,
    ArrayIndexSet,
    ArraySlice,
    ArrayIterable,
    // Reflection (4) — get_type() on primitive pseudo-TypeDefs
    IntGetType,
    FloatGetType,
    BoolGetType,
    StringGetType,
    // Reflection — Type methods (Phase 103)
    TypeFields,
    TypeMethods,
    TypeAttributes,
    TypeContracts,
    TypeImplements,
    TypeGetName,
    TypeGetNamespace,
    TypeGetKind,
    TypeGetIsGeneric,
    // Reflection — FieldInfo methods (Phase 103)
    FieldInfoGet,
    FieldInfoGetName,
    FieldInfoGetDeclaredType,
    FieldInfoGetIsMutable,
    // Reflection — FieldInfo mutation (Phase 107)
    FieldInfoSet,
    // Reflection — MethodInfo methods (Phase 103)
    MethodInfoGetName,
    MethodInfoGetReturnType,
    MethodInfoGetParameters,
    // Reflection — MethodInfo invocation (Phase 107)
    MethodInfoInvoke,
    // Reflection — Generic type queries (Phase 108)
    TypeTypeArgs,
    // Reflection — Per-member attributes (Phase 108)
    MethodInfoAttributes,
    FieldInfoAttributes,
    // Reflection — ParameterInfo methods (Phase 103)
    ParameterInfoGetName,
    ParameterInfoGetType,
    // Reflection — AttributeInfo methods (Phase 103)
    AttributeInfoGetName,
    AttributeInfoGetArgs,
    // Reflection — ContractInfo methods (Phase 103)
    ContractInfoGetName,
    ContractInfoGetType,
    // Hashable (4) — hash() method for primitive types (Phase 116)
    IntHash,
    FloatHash,
    BoolHash,
    StringHash,
}

/// The dispatch table for O(1) contract method resolution.
pub struct DispatchTable {
    table: FxHashMap<DispatchKey, Vec<DispatchTarget>>,
    patterns: Vec<DispatchPatternEntry>,
    /// The contract `Eq` of writ-runtime.
    pub(crate) equality: Option<u32>,
}

struct DispatchPatternEntry {
    type_key: u32,
    contract_key: u32,
    slot: u16,
    target_pattern: Option<(usize, TypeSignature)>,
    contract_pattern: Option<(usize, TypeSignature)>,
    /// Whether this is `==` between two values of the type.
    own_equality: bool,
    target: DispatchTarget,
}

impl DispatchTable {
    pub fn new() -> Self {
        DispatchTable {
            table: FxHashMap::default(),
            patterns: Vec::new(),
            equality: None,
        }
    }

    pub fn insert(&mut self, key: DispatchKey, target: DispatchTarget) {
        if key.type_key == u32::MAX || key.contract_key == u32::MAX {
            return;
        }
        self.table.entry(key).or_default().push(target);
    }

    pub(crate) fn insert_pattern(
        &mut self,
        type_key: u32,
        contract_key: u32,
        slot: u16,
        target_pattern: Option<(usize, TypeSignature)>,
        contract_pattern: Option<(usize, TypeSignature)>,
        own_equality: bool,
        target: DispatchTarget,
    ) {
        if type_key == u32::MAX || contract_key == u32::MAX {
            return;
        }
        self.patterns.push(DispatchPatternEntry {
            type_key,
            contract_key,
            slot,
            target_pattern,
            contract_pattern,
            own_equality,
            target,
        });
    }

    /// Look up a unique legacy entry by exact key (including type_args_hash).
    pub fn get(&self, key: &DispatchKey) -> Option<&DispatchTarget> {
        if key.type_key == u32::MAX || key.contract_key == u32::MAX {
            return None;
        }
        let targets = self.table.get(key)?;
        (targets.len() == 1).then(|| &targets[0])
    }

    /// Look up an entry by (type_key, contract_key, slot), ignoring type_args_hash.
    ///
    /// Used for tests and legacy lookups where type_args_hash is not available.
    /// Ambiguous matches fail closed instead of depending on map iteration order.
    pub fn get_any(&self, type_key: u32, contract_key: u32, slot: u16) -> Option<&DispatchTarget> {
        if type_key == u32::MAX || contract_key == u32::MAX {
            return None;
        }
        let mut targets = self
            .table
            .iter()
            .filter(|(key, _)| {
                key.type_key == type_key && key.contract_key == contract_key && key.slot == slot
            })
            .flat_map(|(_, targets)| targets);
        let first = targets.next()?;
        targets.next().is_none().then_some(first)
    }

    /// The `==` that a type declares for its own values, if it does.
    pub(crate) fn own_equality(
        &self,
        type_key: u32,
        target_type: Option<(usize, &TypeSignature)>,
        modules: &[LoadedModule],
    ) -> Result<Option<&DispatchTarget>, usize> {
        let found: Vec<_> = self
            .patterns
            .iter()
            .filter(|entry| entry.own_equality && entry.type_key == type_key)
            .filter(|entry| {
                // An enum does not carry the types it was made with.
                let (Some((module, pattern)), Some(actual)) = (&entry.target_pattern, target_type)
                else {
                    return true;
                };
                crate::type_specs::matches_impl_specialization(
                    Some((*module, pattern)),
                    Some(actual),
                    None,
                    None,
                    modules,
                )
            })
            .collect();
        match found[..] {
            [] => Ok(None),
            [entry] => Ok(Some(&entry.target)),
            _ => Err(found.len()),
        }
    }

    pub(crate) fn resolve_pattern(
        &self,
        type_key: u32,
        target_type: Option<(usize, &TypeSignature)>,
        contract_key: u32,
        contract_type: Option<(usize, &TypeSignature)>,
        slot: u16,
        modules: &[LoadedModule],
    ) -> Result<Option<&DispatchTarget>, usize> {
        if type_key == u32::MAX || contract_key == u32::MAX {
            return Ok(None);
        }
        let mut matches = self.patterns.iter().filter(|entry| {
            entry.type_key == type_key
                && entry.contract_key == contract_key
                && entry.slot == slot
                && crate::type_specs::matches_impl_specialization(
                    entry
                        .target_pattern
                        .as_ref()
                        .map(|(module, signature)| (*module, signature)),
                    target_type,
                    entry
                        .contract_pattern
                        .as_ref()
                        .map(|(module, signature)| (*module, signature)),
                    contract_type,
                    modules,
                )
        });
        let Some(first) = matches.next() else {
            return Ok(None);
        };
        let mut count = 1;
        for _ in matches {
            count += 1;
        }
        if count == 1 {
            Ok(Some(&first.target))
        } else {
            Err(count)
        }
    }

    pub fn len(&self) -> usize {
        self.table.len()
    }

    pub fn is_empty(&self) -> bool {
        self.table.is_empty() && self.patterns.is_empty()
    }
}

impl Default for DispatchTable {
    fn default() -> Self {
        Self::new()
    }
}

/// Result of executing a single instruction.
pub(crate) enum ExecutionResult {
    /// Instruction executed successfully, continue to next.
    Continue,
    /// Task finished (RET from bottom frame).
    Completed(Value),
    /// Task suspended waiting for host response.
    #[allow(dead_code)]
    Suspended(crate::host::RequestId),
    /// Task crashed with the given message.
    Crash(String),
    /// Execution budget exhausted.
    LimitReached,
    /// DeferEnd instruction encountered (used during defer handler execution).
    DeferComplete,
    /// Task wants to spawn a scoped child task.
    SpawnChild {
        r_dst: u16,
        module_idx: usize,
        method_idx: usize,
        args: Vec<Value>,
    },
    /// Task wants to join another task.
    JoinTask { r_dst: u16, target: TaskId },
    /// Task wants to cancel another task.
    CancelTask { target: TaskId },
    /// Task suspended for debug (breakpoint or step). Unlike Suspended(RequestId),
    /// this does not require a host response to resume — the DAP server controls resume.
    DebugSuspend,
}

/// Execution context bundling all parameters for a single instruction dispatch.
///
/// Created in `execute_one()` after bounds checking, then passed by `&mut` to
/// each handler function in the sub-modules, avoiding repetitive 9-parameter signatures.
pub(super) struct ExecContext<'a> {
    pub task: &'a mut Task,
    pub modules: &'a [LoadedModule],
    pub current_module_idx: usize,
    pub dispatch_table: &'a DispatchTable,
    pub heap: &'a mut dyn GcHeap,
    pub host: &'a mut dyn RuntimeHost,
    pub globals: &'a mut Vec<Vec<Value>>,
    pub next_request_id: &'a mut u32,
    pub entity_registry: &'a mut EntityRegistry,
    pub pool: &'a mut RegisterPool,
    pub reflection: &'a mut ReflectionIndex,
}

/// Look up the source line/col for a given PC in a method's source span table.
/// Returns (0, 0) if no source span covers this PC.
fn lookup_source_location(module: &LoadedModule, method_idx: usize, pc: u32) -> (u32, u16) {
    if method_idx >= module.module.method_bodies.len() {
        return (0, 0);
    }
    let spans = &module.module.method_bodies[method_idx].source_spans;
    // Find the last span with pc <= target_pc (spans sorted by pc)
    let mut best = (0u32, 0u16);
    for span in spans {
        if span.pc <= pc {
            best = (span.line, span.column);
        } else {
            break;
        }
    }
    best
}

/// Execute a single instruction for the given task.
///
/// Fetches the instruction at the current frame's PC, increments PC,
/// then dispatches via exhaustive match.
#[allow(clippy::too_many_arguments)] // dispatch context requires independent mutable borrows; a struct would conflict with borrow checker
pub(crate) fn execute_one(
    task: &mut Task,
    modules: &[LoadedModule],
    current_module_idx: usize,
    dispatch_table: &DispatchTable,
    heap: &mut dyn GcHeap,
    host: &mut dyn RuntimeHost,
    globals: &mut Vec<Vec<Value>>,
    next_request_id: &mut u32,
    entity_registry: &mut EntityRegistry,
    pool: &mut RegisterPool,
    reflection: &mut ReflectionIndex,
) -> ExecutionResult {
    let current_module_idx = task
        .call_stack
        .last()
        .and_then(|frame| frame.module_idx)
        .unwrap_or(current_module_idx);
    let module = &modules[current_module_idx];

    let frame = match task.call_stack.last_mut() {
        Some(f) => f,
        None => return ExecutionResult::Crash("empty call stack".into()),
    };

    let method_idx = frame.method_idx;
    let pc = frame.pc;

    // Bounds check
    if method_idx >= module.decoded_bodies.len() {
        return ExecutionResult::Crash(format!("method index {} out of range", method_idx));
    }
    let body = &module.decoded_bodies[method_idx];
    if pc >= body.len() {
        return ExecutionResult::Crash(format!(
            "PC {} out of range for method {} ({} instructions)",
            pc,
            method_idx,
            body.len()
        ));
    }

    // Debug hook: called before each instruction when debug is active.
    // byte_pc lookup is skipped entirely in non-debug mode (hot path optimization).
    if host.debug_enabled() {
        // Translate instruction index to byte offset only when debug is enabled.
        let byte_pc = module
            .byte_offsets
            .get(method_idx)
            .and_then(|offsets| offsets.get(pc))
            .copied()
            .unwrap_or(0);
        let (line, col) = lookup_source_location(module, method_idx, byte_pc);
        let action = host.before_instruction(
            task.id,
            current_module_idx,
            method_idx as u32,
            byte_pc,
            line,
            col,
        );
        match action {
            DebugAction::Continue => {}
            DebugAction::Break => {
                task.suspend_reason = Some(SuspendReason::Breakpoint {
                    module_idx: current_module_idx,
                    method_idx: method_idx as u32,
                    pc: byte_pc,
                    line,
                    col,
                });
                task.state = TaskState::Suspended;
                return ExecutionResult::DebugSuspend;
            }
            DebugAction::StepOver | DebugAction::StepInto | DebugAction::StepOut => {
                task.suspend_reason = Some(SuspendReason::DebugStep {
                    mode: action,
                    module_idx: current_module_idx,
                    method_idx: method_idx as u32,
                    pc: byte_pc,
                    line,
                    col,
                });
                task.state = TaskState::Suspended;
                return ExecutionResult::DebugSuspend;
            }
            DebugAction::Disconnect => {
                // Host requested disconnect — continue without debug.
                // The host should set its own internal debug_enabled to false
                // so subsequent calls to debug_enabled() return false.
            }
        }
    }

    // Increment PC while we still hold `frame`. The `frame` borrow (a mutable sub-borrow
    // of `task`) ends after this block via Rust's NLL, allowing `task` to be moved
    // into ExecContext below. `task.instructions_executed` is a disjoint field from
    // `task.call_stack`, so the compiler accepts both mutations here.
    frame.pc = pc + 1;
    task.instructions_executed += 1;

    // Borrow the instruction without cloning — the primary hot-path optimization.
    // `instr` borrows `modules` (a shared reference parameter, Copy).
    // `modules` is also stored in ExecContext as a shared reference — same lifetime, no conflict.
    // `Switch::offsets` is a Vec<i32> in the instruction; we pass it as `&[i32]` to exec_switch
    // (signature changed below) to avoid any heap allocation on the dispatch path.
    let instr = &modules[current_module_idx].decoded_bodies[method_idx][pc];

    let mut ctx = ExecContext {
        task,
        modules,
        current_module_idx,
        dispatch_table,
        heap,
        host,
        globals,
        next_request_id,
        entity_registry,
        pool,
        reflection,
    };

    // Extract scalar operands from the borrowed instruction for dispatch.
    // This avoids cloning for all non-Switch variants. For Switch we borrow the slice.
    match instr {
        // ── Meta ──────────────────────────────────────────────
        Instruction::Nop => ExecutionResult::Continue,
        Instruction::Crash { r_msg } => arith::exec_crash(&mut ctx, *r_msg),

        // ── Data Movement ─────────────────────────────────────
        Instruction::Mov { r_dst, r_src } => arith::exec_mov(&mut ctx, *r_dst, *r_src),
        Instruction::LoadInt { r_dst, value } => arith::exec_load_int(&mut ctx, *r_dst, *value),
        Instruction::LoadFloat { r_dst, value } => arith::exec_load_float(&mut ctx, *r_dst, *value),
        Instruction::LoadTrue { r_dst } => arith::exec_load_true(&mut ctx, *r_dst),
        Instruction::LoadFalse { r_dst } => arith::exec_load_false(&mut ctx, *r_dst),
        Instruction::LoadString { r_dst, string_idx } => {
            arith::exec_load_string(&mut ctx, *r_dst, *string_idx)
        }
        Instruction::LoadNull { r_dst } => arith::exec_load_null(&mut ctx, *r_dst),

        // ── Integer Arithmetic ────────────────────────────────
        Instruction::AddI { r_dst, r_a, r_b } => arith::exec_add_i(&mut ctx, *r_dst, *r_a, *r_b),
        Instruction::SubI { r_dst, r_a, r_b } => arith::exec_sub_i(&mut ctx, *r_dst, *r_a, *r_b),
        Instruction::MulI { r_dst, r_a, r_b } => arith::exec_mul_i(&mut ctx, *r_dst, *r_a, *r_b),
        Instruction::DivI { r_dst, r_a, r_b } => arith::exec_div_i(&mut ctx, *r_dst, *r_a, *r_b),
        Instruction::ModI { r_dst, r_a, r_b } => arith::exec_mod_i(&mut ctx, *r_dst, *r_a, *r_b),
        Instruction::NegI { r_dst, r_src } => arith::exec_neg_i(&mut ctx, *r_dst, *r_src),

        // ── Float Arithmetic ──────────────────────────────────
        Instruction::AddF { r_dst, r_a, r_b } => arith::exec_add_f(&mut ctx, *r_dst, *r_a, *r_b),
        Instruction::SubF { r_dst, r_a, r_b } => arith::exec_sub_f(&mut ctx, *r_dst, *r_a, *r_b),
        Instruction::MulF { r_dst, r_a, r_b } => arith::exec_mul_f(&mut ctx, *r_dst, *r_a, *r_b),
        Instruction::DivF { r_dst, r_a, r_b } => arith::exec_div_f(&mut ctx, *r_dst, *r_a, *r_b),
        Instruction::ModF { r_dst, r_a, r_b } => arith::exec_mod_f(&mut ctx, *r_dst, *r_a, *r_b),
        Instruction::NegF { r_dst, r_src } => arith::exec_neg_f(&mut ctx, *r_dst, *r_src),

        // ── Bitwise & Logical ─────────────────────────────────
        Instruction::BitAnd { r_dst, r_a, r_b } => {
            arith::exec_bit_and(&mut ctx, *r_dst, *r_a, *r_b)
        }
        Instruction::BitOr { r_dst, r_a, r_b } => arith::exec_bit_or(&mut ctx, *r_dst, *r_a, *r_b),
        Instruction::Shl { r_dst, r_a, r_b } => arith::exec_shl(&mut ctx, *r_dst, *r_a, *r_b),
        Instruction::Shr { r_dst, r_a, r_b } => arith::exec_shr(&mut ctx, *r_dst, *r_a, *r_b),
        Instruction::Not { r_dst, r_src } => arith::exec_not(&mut ctx, *r_dst, *r_src),

        // ── Comparison ────────────────────────────────────────
        Instruction::CmpEqI { r_dst, r_a, r_b } => {
            arith::exec_cmp_eq_i(&mut ctx, *r_dst, *r_a, *r_b)
        }
        Instruction::CmpEqF { r_dst, r_a, r_b } => {
            arith::exec_cmp_eq_f(&mut ctx, *r_dst, *r_a, *r_b)
        }
        Instruction::CmpEqB { r_dst, r_a, r_b } => {
            arith::exec_cmp_eq_b(&mut ctx, *r_dst, *r_a, *r_b)
        }
        Instruction::CmpEqS { r_dst, r_a, r_b } => {
            arith::exec_cmp_eq_s(&mut ctx, *r_dst, *r_a, *r_b)
        }
        Instruction::CmpLtI { r_dst, r_a, r_b } => {
            arith::exec_cmp_lt_i(&mut ctx, *r_dst, *r_a, *r_b)
        }
        Instruction::CmpEqR { r_dst, r_a, r_b } => {
            arith::exec_cmp_eq_r(&mut ctx, *r_dst, *r_a, *r_b)
        }
        Instruction::CmpLtF { r_dst, r_a, r_b } => {
            arith::exec_cmp_lt_f(&mut ctx, *r_dst, *r_a, *r_b)
        }

        // ── Control Flow ──────────────────────────────────────
        Instruction::Br { offset } => arith::exec_br(&mut ctx, *offset),
        Instruction::BrTrue { r_cond, offset } => arith::exec_br_true(&mut ctx, *r_cond, *offset),
        Instruction::BrFalse { r_cond, offset } => arith::exec_br_false(&mut ctx, *r_cond, *offset),
        Instruction::Switch { r_tag, offsets } => arith::exec_switch(&mut ctx, *r_tag, offsets),

        Instruction::Ret { r_src } => {
            let ret_val = ctx.task.call_stack.last().unwrap().registers[*r_src as usize];
            execute_ret(
                ctx.task,
                ret_val,
                ctx.modules,
                ctx.current_module_idx,
                ctx.dispatch_table,
                ctx.heap,
                ctx.host,
                ctx.globals,
                ctx.next_request_id,
                ctx.entity_registry,
                ctx.pool,
                ctx.reflection,
            )
        }
        Instruction::RetVoid => execute_ret(
            ctx.task,
            Value::Void,
            ctx.modules,
            ctx.current_module_idx,
            ctx.dispatch_table,
            ctx.heap,
            ctx.host,
            ctx.globals,
            ctx.next_request_id,
            ctx.entity_registry,
            ctx.pool,
            ctx.reflection,
        ),

        // ── Calls & Delegates ─────────────────────────────────
        Instruction::Call {
            r_dst,
            method_idx,
            r_base,
            argc,
        } => calls::exec_call(&mut ctx, *r_dst, *method_idx, *r_base, *argc),
        Instruction::CallVirt {
            r_dst,
            r_obj,
            contract_idx,
            slot,
            r_base,
            argc,
        } => calls::exec_call_virt(
            &mut ctx,
            *r_dst,
            *r_obj,
            *contract_idx,
            *slot,
            *r_base,
            *argc,
        ),
        Instruction::CallExtern {
            r_dst,
            extern_idx,
            r_base,
            argc,
        } => calls::exec_call_extern(&mut ctx, *r_dst, *extern_idx, *r_base, *argc),
        Instruction::NewDelegate {
            r_dst,
            method_idx,
            r_target,
        } => calls::exec_new_delegate(&mut ctx, *r_dst, *method_idx, *r_target),
        Instruction::CallIndirect {
            r_dst,
            r_delegate,
            r_base,
            argc,
        } => calls::exec_call_indirect(&mut ctx, *r_dst, *r_delegate, *r_base, *argc),
        Instruction::TailCall {
            method_idx,
            r_base,
            argc,
        } => calls::exec_tail_call(&mut ctx, *method_idx, *r_base, *argc),

        // ── Object Model ──────────────────────────────────────
        Instruction::New {
            r_dst,
            type_idx,
            field_count,
            r_base,
        } => objects::exec_new(&mut ctx, *r_dst, *type_idx, *field_count, *r_base),
        Instruction::GetField {
            r_dst,
            r_obj,
            field_token,
        } => objects::exec_get_field(&mut ctx, *r_dst, *r_obj, *field_token),
        Instruction::SetField {
            r_obj,
            field_token,
            r_val,
        } => objects::exec_set_field(&mut ctx, *r_obj, *field_token, *r_val),

        // ── Entity Instructions ───────────────────────────────
        Instruction::SpawnEntity {
            r_dst,
            type_idx,
            field_count,
            r_base,
        } => entities::exec_spawn_entity(&mut ctx, *r_dst, *type_idx, *field_count, *r_base),
        Instruction::InitEntity { r_entity } => entities::exec_init_entity(&mut ctx, *r_entity),
        Instruction::DestroyEntity { r_entity } => {
            entities::exec_destroy_entity(&mut ctx, *r_entity)
        }
        Instruction::GetComponent {
            r_dst,
            r_entity,
            comp_type_idx,
        } => entities::exec_get_component(&mut ctx, *r_dst, *r_entity, *comp_type_idx, false),
        Instruction::GetComponentOpt {
            r_dst,
            r_entity,
            comp_type_idx,
        } => entities::exec_get_component(&mut ctx, *r_dst, *r_entity, *comp_type_idx, true),
        Instruction::GetOrCreate { r_dst, type_idx } => {
            entities::exec_get_or_create(&mut ctx, *r_dst, *type_idx)
        }
        Instruction::FindAll { r_dst, type_idx } => {
            entities::exec_find_all(&mut ctx, *r_dst, *type_idx)
        }
        Instruction::EntityIsAlive { r_dst, r_entity } => {
            entities::exec_entity_is_alive(&mut ctx, *r_dst, *r_entity)
        }

        // ── Arrays ────────────────────────────────────────────
        Instruction::NewArray {
            r_dst,
            default_kind,
        } => objects::exec_new_array(&mut ctx, *r_dst, *default_kind),
        Instruction::ArrayInit {
            r_dst,
            default_kind,
            count,
            r_base,
        } => objects::exec_array_init(&mut ctx, *r_dst, *default_kind, *count, *r_base),
        Instruction::ArrayLoad {
            r_dst,
            r_arr,
            r_idx,
        } => objects::exec_array_load(&mut ctx, *r_dst, *r_arr, *r_idx),
        Instruction::ArrayStore {
            r_arr,
            r_idx,
            r_val,
        } => objects::exec_array_store(&mut ctx, *r_arr, *r_idx, *r_val),
        Instruction::ArrayLen { r_dst, r_arr } => objects::exec_array_len(&mut ctx, *r_dst, *r_arr),
        Instruction::ArrayResize { r_arr, r_new_len } => {
            objects::exec_array_resize(&mut ctx, *r_arr, *r_new_len)
        }
        Instruction::ArrayCopy {
            r_dst_arr,
            r_dst_idx,
            r_src_arr,
            r_src_idx,
            r_len,
        } => objects::exec_array_copy(
            &mut ctx, *r_dst_arr, *r_dst_idx, *r_src_arr, *r_src_idx, *r_len,
        ),
        Instruction::ArraySlice {
            r_dst,
            r_arr,
            r_start,
            r_end,
        } => objects::exec_array_slice(&mut ctx, *r_dst, *r_arr, *r_start, *r_end),
        Instruction::NewArraySized {
            r_dst,
            default_kind,
            r_len,
        } => objects::exec_new_array_sized(&mut ctx, *r_dst, *default_kind, *r_len),
        Instruction::NewArrayFilled {
            r_dst,
            default_kind,
            r_len,
            r_fill,
        } => objects::exec_new_array_filled(&mut ctx, *r_dst, *default_kind, *r_len, *r_fill),

        // ── Type Operations — Option ──────────────────────────
        Instruction::WrapSome { r_dst, r_val } => objects::exec_wrap_some(&mut ctx, *r_dst, *r_val),
        Instruction::Unwrap { r_dst, r_opt } => objects::exec_unwrap(&mut ctx, *r_dst, *r_opt),
        Instruction::IsSome { r_dst, r_opt } => objects::exec_is_some(&mut ctx, *r_dst, *r_opt),
        Instruction::IsNone { r_dst, r_opt } => objects::exec_is_none(&mut ctx, *r_dst, *r_opt),

        // ── Type Operations — Result ──────────────────────────
        Instruction::WrapOk { r_dst, r_val } => objects::exec_wrap_ok(&mut ctx, *r_dst, *r_val),
        Instruction::WrapErr { r_dst, r_err } => objects::exec_wrap_err(&mut ctx, *r_dst, *r_err),
        Instruction::UnwrapOk { r_dst, r_result } => {
            objects::exec_unwrap_ok(&mut ctx, *r_dst, *r_result)
        }
        Instruction::IsOk { r_dst, r_result } => objects::exec_is_ok(&mut ctx, *r_dst, *r_result),
        Instruction::IsErr { r_dst, r_result } => objects::exec_is_err(&mut ctx, *r_dst, *r_result),
        Instruction::ExtractErr { r_dst, r_result } => {
            objects::exec_extract_err(&mut ctx, *r_dst, *r_result)
        }

        // ── Type Operations — Enum ────────────────────────────
        Instruction::NewEnum {
            r_dst,
            type_idx,
            tag,
            field_count,
            r_base,
        } => objects::exec_new_enum(&mut ctx, *r_dst, *type_idx, *tag, *field_count, *r_base),
        Instruction::GetTag { r_dst, r_enum } => objects::exec_get_tag(&mut ctx, *r_dst, *r_enum),
        Instruction::ExtractField {
            r_dst,
            r_enum,
            field_idx,
        } => objects::exec_extract_field(&mut ctx, *r_dst, *r_enum, *field_idx),

        // ── Concurrency ───────────────────────────────────────
        Instruction::SpawnTask {
            r_dst,
            method_idx,
            r_base,
            argc,
        } => concurrency::exec_spawn_task(&mut ctx, *r_dst, *method_idx, *r_base, *argc),
        Instruction::Join { r_dst, r_task } => concurrency::exec_join(&mut ctx, *r_dst, *r_task),
        Instruction::Cancel { r_task } => concurrency::exec_cancel(&mut ctx, *r_task),
        Instruction::DeferPush {
            r_dst: _,
            method_idx,
        } => concurrency::exec_defer_push(&mut ctx, *method_idx as usize),
        Instruction::DeferPop => concurrency::exec_defer_pop(&mut ctx),
        Instruction::DeferEnd => ExecutionResult::DeferComplete,

        // ── Globals & Atomics ─────────────────────────────────
        Instruction::LoadGlobal { r_dst, global_idx } => {
            concurrency::exec_load_global(&mut ctx, *r_dst, *global_idx)
        }
        Instruction::StoreGlobal { global_idx, r_src } => {
            concurrency::exec_store_global(&mut ctx, *global_idx, *r_src)
        }
        Instruction::AtomicBegin => {
            ctx.task.atomic_depth += 1;
            ExecutionResult::Continue
        }
        Instruction::AtomicEnd => concurrency::exec_atomic_end(&mut ctx),

        // ── Conversion ────────────────────────────────────────
        Instruction::I2f { r_dst, r_src } => arith::exec_i2f(&mut ctx, *r_dst, *r_src),
        Instruction::F2i { r_dst, r_src } => arith::exec_f2i(&mut ctx, *r_dst, *r_src),
        Instruction::I2s { r_dst, r_src } => arith::exec_i2s(&mut ctx, *r_dst, *r_src),
        Instruction::F2s { r_dst, r_src } => arith::exec_f2s(&mut ctx, *r_dst, *r_src),
        Instruction::B2s { r_dst, r_src } => arith::exec_b2s(&mut ctx, *r_dst, *r_src),
        Instruction::Convert { r_dst, r_src, .. } => arith::exec_convert(&mut ctx, *r_dst, *r_src),
        Instruction::S2i { r_dst, r_src } => arith::exec_s2i(&mut ctx, *r_dst, *r_src),
        Instruction::S2f { r_dst, r_src } => arith::exec_s2f(&mut ctx, *r_dst, *r_src),
        Instruction::S2b { r_dst, r_src } => arith::exec_s2b(&mut ctx, *r_dst, *r_src),

        // ── Strings ───────────────────────────────────────────
        Instruction::StrConcat { r_dst, r_a, r_b } => {
            arith::exec_str_concat(&mut ctx, *r_dst, *r_a, *r_b)
        }
        Instruction::StrBuild {
            r_dst,
            count,
            r_base,
        } => arith::exec_str_build(&mut ctx, *r_dst, *count, *r_base),
        Instruction::StrLen { r_dst, r_str } => arith::exec_str_len(&mut ctx, *r_dst, *r_str),
        Instruction::StrTrim { r_dst, r_src } => arith::exec_str_trim(&mut ctx, *r_dst, *r_src),
        Instruction::StrToUpper { r_dst, r_src } => {
            arith::exec_str_to_upper(&mut ctx, *r_dst, *r_src)
        }
        Instruction::StrToLower { r_dst, r_src } => {
            arith::exec_str_to_lower(&mut ctx, *r_dst, *r_src)
        }
        Instruction::StrStartsWith {
            r_dst,
            r_str,
            r_prefix,
        } => arith::exec_str_starts_with(&mut ctx, *r_dst, *r_str, *r_prefix),
        Instruction::StrEndsWith {
            r_dst,
            r_str,
            r_suffix,
        } => arith::exec_str_ends_with(&mut ctx, *r_dst, *r_str, *r_suffix),
        Instruction::StrContains {
            r_dst,
            r_str,
            r_sub,
        } => arith::exec_str_contains(&mut ctx, *r_dst, *r_str, *r_sub),
        Instruction::StrSplit {
            r_dst,
            r_str,
            r_sep,
        } => arith::exec_str_split(&mut ctx, *r_dst, *r_str, *r_sep),
        Instruction::StrReplace {
            r_dst,
            r_str,
            r_from,
            r_to,
        } => arith::exec_str_replace(&mut ctx, *r_dst, *r_str, *r_from, *r_to),

        // ── Boxing ────────────────────────────────────────────
        Instruction::Box { r_dst, r_val } => arith::exec_box(&mut ctx, *r_dst, *r_val),
        Instruction::Unbox { r_dst, r_boxed } => arith::exec_unbox(&mut ctx, *r_dst, *r_boxed),

        // ── Reflection ────────────────────────────────────────
        Instruction::TypeOf { r_dst, type_idx } => {
            // Decode metadata token: bits 31-24 = table_id, bits 23-0 = row_index (1-based).
            // table_id 4 = TypeSpec (generic instantiation, e.g. typeof(Array<int>))
            // table_id 2 = TypeDef (non-generic type)
            let table_id = (*type_idx >> 24) as u8;
            let row_0based = ((*type_idx & 0x00FF_FFFF) as usize).saturating_sub(1);
            let href = if table_id == 4 {
                // TypeSpec token — generic instantiation
                ctx.reflection.get_or_alloc_typespec_type(
                    ctx.current_module_idx,
                    row_0based,
                    ctx.heap,
                    ctx.modules,
                )
            } else {
                // TypeDef token (or any other) — non-generic type
                ctx.reflection.get_or_alloc_type(
                    ctx.current_module_idx,
                    row_0based,
                    ctx.heap,
                    ctx.modules,
                )
            };
            let frame = ctx.task.call_stack.last_mut().unwrap();
            frame.registers[*r_dst as usize] = Value::Ref(href);
            ExecutionResult::Continue
        }
    }
}

/// Execute instructions in a batch without returning to the scheduler between them.
///
/// Holds `&mut Task` across the entire batch, eliminating the per-instruction
/// HashMap task lookup that `run_one_task` would otherwise perform. Terminates
/// the batch on any non-Continue result or when the instruction budget is exhausted.
///
/// When `host.debug_enabled()` is true, falls back to single-instruction dispatch
/// to preserve the per-instruction `before_instruction` hook behavior.
#[allow(clippy::too_many_arguments)]
pub(crate) fn execute_batch(
    task: &mut Task,
    modules: &[LoadedModule],
    current_module_idx: usize,
    dispatch_table: &DispatchTable,
    heap: &mut dyn GcHeap,
    host: &mut dyn RuntimeHost,
    globals: &mut Vec<Vec<Value>>,
    next_request_id: &mut u32,
    entity_registry: &mut EntityRegistry,
    pool: &mut RegisterPool,
    reflection: &mut ReflectionIndex,
    limit: u64,
) -> ExecutionResult {
    // DISPATCH-04: debug path — single instruction to preserve per-instruction hooks
    if host.debug_enabled() {
        return execute_one(
            task,
            modules,
            current_module_idx,
            dispatch_table,
            heap,
            host,
            globals,
            next_request_id,
            entity_registry,
            pool,
            reflection,
        );
    }

    let mut executed: u64 = 0;

    loop {
        // DISPATCH-03: respect limit with atomic-section awareness (never yield mid-atomic)
        if limit > 0 && executed >= limit && task.atomic_depth == 0 {
            return ExecutionResult::LimitReached;
        }

        // DISPATCH-01/DISPATCH-05: execute_one fetches task.call_stack.last_mut() fresh
        // on every call, so frame reference is always current after Call/Ret/TailCall
        let result = execute_one(
            task,
            modules,
            current_module_idx,
            dispatch_table,
            heap,
            host,
            globals,
            next_request_id,
            entity_registry,
            pool,
            reflection,
        );
        executed += 1;

        // DISPATCH-02: continue only on Continue; terminate on everything else
        match result {
            ExecutionResult::Continue => continue,
            other => return other,
        }
    }
}

// ── Helper functions ──────────────────────────────────────────────

/// Execute RET: run defer handlers in LIFO order, pop frame, deliver return value.
#[inline]
#[allow(clippy::too_many_arguments)] // mirrors execute_one parameter set for return with defer handler execution
fn execute_ret(
    task: &mut Task,
    ret_val: Value,
    modules: &[LoadedModule],
    current_module_idx: usize,
    dispatch_table: &DispatchTable,
    heap: &mut dyn GcHeap,
    host: &mut dyn RuntimeHost,
    globals: &mut Vec<Vec<Value>>,
    next_request_id: &mut u32,
    entity_registry: &mut EntityRegistry,
    pool: &mut RegisterPool,
    reflection: &mut ReflectionIndex,
) -> ExecutionResult {
    // Step 1: Run defers in LIFO order
    while let Some(handler_pc) = task.call_stack.last_mut().unwrap().defer_stack.pop() {
        if let Err(secondary) = execute_defer_handler(
            task,
            handler_pc,
            modules,
            current_module_idx,
            dispatch_table,
            heap,
            host,
            globals,
            next_request_id,
            entity_registry,
            pool,
            reflection,
        ) {
            host.on_log(
                LogLevel::Error,
                &format!("secondary crash in defer: {}", secondary),
            );
        }
    }

    // Step 2: Fire on_function_exit hook before popping, then pop frame
    if host.debug_enabled() {
        let (exiting_module_idx, exiting_method_idx) = task
            .call_stack
            .last()
            .map(|f| (f.module_idx.unwrap_or(current_module_idx), f.method_idx))
            .unwrap_or((current_module_idx, 0));
        host.on_function_exit(task.id, exiting_module_idx, exiting_method_idx as u32);
    }
    let popped = task.call_stack.pop().unwrap();
    // Extract return_register (Copy u16) before moving registers into pool
    let return_register = popped.return_register;
    pool.release(popped.registers);

    // Step 3: Deliver result
    if task.call_stack.is_empty() {
        task.state = TaskState::Completed;
        task.return_value = Some(ret_val);
        ExecutionResult::Completed(ret_val)
    } else {
        let caller = task.call_stack.last_mut().unwrap();
        // HOOK_RETURN_SINK (u16::MAX) is used by lifecycle hook frames to discard
        // the return value without writing to any caller register.
        if return_register != u16::MAX {
            caller.registers[return_register as usize] = ret_val;
        }
        ExecutionResult::Continue
    }
}

/// Execute a defer handler starting at `handler_pc` within the current method.
/// Runs instructions until DeferEnd is encountered.
/// Returns Ok(()) on success, Err(message) on crash (secondary crash).
#[allow(clippy::too_many_arguments)] // mirrors execute_one parameter set for defer handler execution
pub(crate) fn execute_defer_handler(
    task: &mut Task,
    handler_pc: usize,
    modules: &[LoadedModule],
    current_module_idx: usize,
    dispatch_table: &DispatchTable,
    heap: &mut dyn GcHeap,
    host: &mut dyn RuntimeHost,
    globals: &mut Vec<Vec<Value>>,
    next_request_id: &mut u32,
    entity_registry: &mut EntityRegistry,
    pool: &mut RegisterPool,
    reflection: &mut ReflectionIndex,
) -> Result<(), String> {
    // Save current PC
    let saved_pc = task.call_stack.last().unwrap().pc;

    // Set PC to defer handler
    task.call_stack.last_mut().unwrap().pc = handler_pc;

    loop {
        let result = execute_one(
            task,
            modules,
            current_module_idx,
            dispatch_table,
            heap,
            host,
            globals,
            next_request_id,
            entity_registry,
            pool,
            reflection,
        );
        match result {
            ExecutionResult::Continue => continue,
            ExecutionResult::DeferComplete => {
                // Restore PC
                if let Some(frame) = task.call_stack.last_mut() {
                    frame.pc = saved_pc;
                }
                return Ok(());
            }
            ExecutionResult::Crash(msg) => {
                // Restore PC
                if let Some(frame) = task.call_stack.last_mut() {
                    frame.pc = saved_pc;
                }
                return Err(msg);
            }
            ExecutionResult::Completed(_) => {
                return Ok(());
            }
            ExecutionResult::Suspended(_) if task.gives_up_question() => {
                if let Some(frame) = task.call_stack.last_mut() {
                    frame.pc = saved_pc;
                }
                return Err("a defer cannot wait for an answer of the host".into());
            }
            _ => continue,
        }
    }
}

/// The instruction that a frame of a task is at: the one that crashed or waits, and in
/// the callers the one that called.
///
/// The counter of a frame is moved on before its instruction runs, so it is one behind
/// what it seems, except where the instruction is still to be run.
pub(crate) fn instruction_of_frame(
    task: &Task,
    index: usize,
    modules: &[LoadedModule],
    root_module_idx: usize,
    entities: &EntityRegistry,
) -> usize {
    let frame = &task.call_stack[index];
    let is_innermost = index + 1 == task.call_stack.len();
    // DESTROY_ENTITY runs a second time once the hook of the entity is done.
    let runs_next = if is_innermost {
        task.state == TaskState::Suspended
            && matches!(
                task.suspend_reason,
                Some(SuspendReason::Breakpoint { .. } | SuspendReason::DebugStep { .. })
            )
    } else {
        entity_in_destruction(frame, modules, root_module_idx, entities).is_some()
    };
    if runs_next {
        frame.pc
    } else {
        frame.pc.saturating_sub(1)
    }
}

/// The entity whose destruction a frame goes on with: its hook ran or still runs.
fn entity_in_destruction(
    frame: &CallFrame,
    modules: &[LoadedModule],
    root_module_idx: usize,
    entities: &EntityRegistry,
) -> Option<EntityId> {
    let module = &modules[frame.module_idx.unwrap_or(root_module_idx)];
    let body = module.decoded_bodies.get(frame.method_idx)?;
    let Instruction::DestroyEntity { r_entity } = body.get(frame.pc)? else {
        return None;
    };
    let Value::Entity(entity) = frame.registers.get(*r_entity as usize)? else {
        return None;
    };
    (entities.state(*entity) == Some(EntityState::Destroying)).then_some(*entity)
}

/// Tell the host about a crash inside a lifecycle hook.
pub(crate) fn log_hook_crash(
    task: &Task,
    msg: &str,
    modules: &[LoadedModule],
    root_module_idx: usize,
    host: &mut dyn RuntimeHost,
) {
    for frame in task.call_stack.iter().rev() {
        let module = &modules[frame.module_idx.unwrap_or(root_module_idx)].module;
        let Some(method) = module.method_defs.get(frame.method_idx) else {
            continue;
        };
        let kind = writ_module::HookKind::from_flags(method.flags);
        if kind == writ_module::HookKind::None {
            continue;
        }
        let row = method.owner.row_index().unwrap_or(0) as usize;
        let owner = row.checked_sub(1).and_then(|row| module.type_defs.get(row));
        let name = owner
            .and_then(|owner| writ_module::heap::read_string(&module.string_heap, owner.name).ok());
        let (name, event) = (name.unwrap_or("?"), kind.event_name());
        host.on_log(
            LogLevel::Error,
            &format!("lifecycle hook `on {event}` of `{name}` crashed: {msg}"),
        );
        return;
    }
}

/// Execute crash propagation: unwind the entire call stack, running defer handlers
/// at each frame level in LIFO order. Secondary crashes are logged and swallowed.
#[allow(clippy::too_many_arguments)] // crash propagation requires full runtime context for defer handlers
pub(crate) fn execute_crash(
    task: &mut Task,
    msg: String,
    modules: &[LoadedModule],
    current_module_idx: usize,
    dispatch_table: &DispatchTable,
    heap: &mut dyn GcHeap,
    host: &mut dyn RuntimeHost,
    globals: &mut Vec<Vec<Value>>,
    next_request_id: &mut u32,
    entity_registry: &mut EntityRegistry,
    pool: &mut RegisterPool,
    reflection: &mut ReflectionIndex,
) {
    // Build crash info BEFORE unwinding — preserve register values so the DAP debugger
    // can inspect local variables at the crash point. Resolve method names and source
    // locations from the module's debug info so any consumer (LSP, DAP, CLI) gets rich
    // crash data without needing to repeat the resolution logic.
    let crash_info = crate::error::CrashInfo {
        message: msg.clone(),
        stack_trace: task
            .call_stack
            .iter()
            .enumerate()
            .rev()
            .map(|(index, f)| {
                let pc =
                    instruction_of_frame(task, index, modules, current_module_idx, entity_registry);
                let frame_module_idx = f.module_idx.unwrap_or(current_module_idx);
                let loaded = &modules[frame_module_idx];

                // Resolve method name from string heap
                let method_name = loaded
                    .module
                    .method_defs
                    .get(f.method_idx)
                    .and_then(|def| {
                        writ_module::heap::read_string(&loaded.module.string_heap, def.name).ok()
                    })
                    .map(|s| s.to_string())
                    .unwrap_or_default();

                // Convert instruction-index PC to byte-offset PC
                let byte_pc = loaded
                    .byte_offsets
                    .get(f.method_idx)
                    .and_then(|offsets| offsets.get(pc))
                    .copied()
                    .unwrap_or(0);

                // Resolve source location: find largest span.pc <= byte_pc
                let (line, column) = loaded
                    .module
                    .method_bodies
                    .get(f.method_idx)
                    .and_then(|body| {
                        body.source_spans
                            .iter()
                            .filter(|span| span.pc <= byte_pc)
                            .max_by_key(|span| span.pc)
                            .map(|span| (span.line, span.column as u32))
                    })
                    .unwrap_or((0, 0));

                crate::error::StackFrame {
                    module_idx: frame_module_idx,
                    method_idx: f.method_idx,
                    method_name,
                    pc,
                    line,
                    column,
                    registers: f.registers.clone(),
                }
            })
            .collect(),
    };

    let destroyed_by_host = match task.pending_request {
        Some((_, HostRequest::DestroyEntity { entity, .. })) => Some(entity),
        _ => None,
    };
    // An entity does not survive a crash of its `on destroy`.
    let frames = task.call_stack.iter();
    let dying: Vec<EntityId> = frames
        .filter_map(|frame| {
            entity_in_destruction(frame, modules, current_module_idx, entity_registry)
        })
        .collect();

    // The host already knows that it has to destroy this one.
    if task.gives_up_question()
        && let Some(entity) = destroyed_by_host
    {
        entity_registry.end(entity);
    }

    // Unwind all frames, executing defers at each level
    while !task.call_stack.is_empty() {
        while let Some(handler_pc) = task.call_stack.last_mut().unwrap().defer_stack.pop() {
            if let Err(secondary) = execute_defer_handler(
                task,
                handler_pc,
                modules,
                current_module_idx,
                dispatch_table,
                heap,
                host,
                globals,
                next_request_id,
                entity_registry,
                pool,
                reflection,
            ) {
                host.on_log(
                    LogLevel::Error,
                    &format!(
                        "secondary crash in defer during crash unwind: {}",
                        secondary
                    ),
                );
            }
        }
        let frame = task.call_stack.pop().unwrap();
        pool.release(frame.registers);
    }

    for entity in dying {
        entity_registry.end(entity);
        let req_id = RequestId(*next_request_id);
        *next_request_id += 1;
        let task_id = task.id;
        let _ = host.on_request(req_id, &HostRequest::DestroyEntity { task_id, entity });
    }
    if let Some(entity) = task.destroys.take() {
        entity_registry.end(entity);
    }

    task.state = TaskState::Cancelled;
    task.crash_info = Some(crash_info);
    host.on_log(
        LogLevel::Error,
        &format!("task {} crashed: {}", task.id.index, msg),
    );
}
