use crate::entity::EntityType;
use crate::frame::Ending;
use crate::full_type::FullType;
use crate::heap::HeapObject;
use crate::host::{HostRequest, HostResponse, RequestId};
use crate::shown::Reader;
use crate::type_specs::{NominalSpace, entity_type_key};
use crate::value::Value;
use writ_module::signature::TypeSignature;
use writ_module::tables::TableId;

use super::entities::{ask, entity_type, or_end};
use super::unwind::{self, Step, Surroundings};
use super::{DispatchTarget, ExecContext, ExecutionResult, IntrinsicId, helpers, intrinsics};

#[inline]
pub(super) fn exec_call(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    method_idx: u32,
    r_base: u16,
    argc: u16,
) -> ExecutionResult {
    let caller_register_count = ctx.task.call_stack.last().unwrap().registers.len();
    if let Err(message) =
        validate_call_site_registers("CALL", caller_register_count, r_dst, r_base, argc)
    {
        return ExecutionResult::Crash(message);
    }

    let (target_module_idx, method_idx) =
        match resolve_call_target(method_idx, ctx.modules, ctx.current_module_idx) {
            Ok(target) => target,
            Err(message) => return ExecutionResult::Crash(message),
        };
    let (reg_count, param_count) =
        match checked_method_register_count("CALL", ctx.modules, target_module_idx, method_idx) {
            Ok(reg_count) => reg_count,
            Err(message) => return ExecutionResult::Crash(message),
        };
    if let Err(message) = validate_method_param_count("CALL", param_count, argc as usize) {
        return ExecutionResult::Crash(message);
    }
    if let Err(message) = validate_callee_register_capacity("CALL", reg_count, argc, 0) {
        return ExecutionResult::Crash(message);
    }

    // Push callee frame immediately, then use split_at_mut for disjoint caller/callee access
    ctx.task
        .call_stack
        .push(crate::frame::CallFrame::with_pool_in_module(
            ctx.pool,
            target_module_idx,
            method_idx,
            reg_count,
            r_dst,
        ));
    let stack_len = ctx.task.call_stack.len();
    let (bottom, top) = ctx.task.call_stack.split_at_mut(stack_len - 1);
    let caller = bottom.last().unwrap();
    let callee = &mut top[0];
    for i in 0..argc as usize {
        callee.registers[i] = caller.registers[r_base as usize + i];
    }

    if ctx.host.debug_enabled() {
        ctx.host
            .on_function_enter(ctx.task.id, target_module_idx, method_idx as u32);
    }
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_call_virt(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    r_obj: u16,
    contract_idx: u32,
    slot: u16,
    r_base: u16,
    argc: u16,
) -> ExecutionResult {
    let caller_register_count = ctx.task.call_stack.last().unwrap().registers.len();
    if let Err(message) =
        validate_call_site_registers("CALL_VIRT", caller_register_count, r_dst, r_base, argc)
    {
        return ExecutionResult::Crash(message);
    }
    let r_obj_idx = match checked_register("CALL_VIRT", caller_register_count, r_obj, "receiver") {
        Ok(r_obj) => r_obj,
        Err(message) => return ExecutionResult::Crash(message),
    };
    if r_obj != r_base {
        return ExecutionResult::Crash(format!(
            "CALL_VIRT: receiver register r{r_obj} must equal argument base r{r_base}"
        ));
    }
    if argc == 0 {
        return ExecutionResult::Crash(
            "CALL_VIRT: argument block must include the receiver".to_string(),
        );
    }
    let obj_val = ctx.task.call_stack.last().unwrap().registers[r_obj_idx];

    // Resolve contract_key from the contract_idx in the current module
    let contract_key =
        resolve_contract_key_from_idx(contract_idx, ctx.modules, ctx.current_module_idx);
    if contract_key == u32::MAX {
        return ExecutionResult::Crash(format!(
            "CALL_VIRT: unresolved contract token 0x{contract_idx:08x}"
        ));
    }

    let contract_token = writ_module::MetadataToken(contract_idx);
    let contract_type = if contract_token.table_id() == 4 {
        let of = ctx.current_module_idx;
        let found = FullType::of_token(contract_token, of, NominalSpace::Contract, ctx.modules);
        if found.is_none() {
            return ExecutionResult::Crash(format!(
                "CALL_VIRT: malformed contract TypeSpec token 0x{contract_idx:08x}"
            ));
        }
        found
    } else {
        None
    };

    // `Eq` of a type that the code names has an implementation. Without a name, or where a
    // type parameter stands for the type, the value has to be asked.
    let is_open = contract_type.as_ref().is_none_or(FullType::is_open);
    if argc == 2 && is_open && ctx.dispatch_table.equality == Some(contract_key) {
        return exec_equality(ctx, r_dst, r_base);
    }

    // Determine type_key from the object value's runtime type
    let (type_key, target_type) = match runtime_type(ctx, obj_val) {
        Ok(found) => found,
        Err(end) => return end,
    };
    if type_key == u32::MAX {
        return ExecutionResult::Crash(
            "CALL_VIRT: receiver has no resolvable runtime type".to_string(),
        );
    }

    let resolved_target = match ctx.dispatch_table.resolve_pattern(
        type_key,
        target_type.as_ref(),
        contract_key,
        contract_type.as_ref(),
        slot,
    ) {
        Ok(target) => target.copied(),
        Err(count) => {
            return ExecutionResult::Crash(format!(
                "CALL_VIRT: ambiguous implementation ({count} matches) for type_key=0x{type_key:08x}, contract_key=0x{contract_key:08x}, slot={slot}"
            ));
        }
    };

    let Some(target) = resolved_target else {
        return ExecutionResult::Crash(format!(
            "CALL_VIRT: no implementation for type_key=0x{type_key:08x}, contract_key=0x{contract_key:08x}, slot={slot}"
        ));
    };
    call_target(ctx, target, r_dst, r_obj, r_base, argc)
}

/// The key of the type of a value, and the type itself if it has type arguments.
fn runtime_type(
    ctx: &mut ExecContext<'_>,
    value: Value,
) -> Result<(u32, Option<FullType>), ExecutionResult> {
    if let Value::Entity(entity) = value
        && let Some(found) = entity_type(ctx, entity)?
    {
        let key = entity_type_key(&found);
        let EntityType {
            module_idx,
            type_def_idx,
            args,
        } = found;
        let full = FullType::Named {
            module_idx,
            type_def_idx,
            args,
        };
        let has_args = !matches!(&full, FullType::Named { args, .. } if args.is_empty());
        return Ok((key, has_args.then_some(full)));
    }
    let key = resolve_runtime_type_key(value, ctx.heap, ctx.modules);
    let Some((module_idx, token)) = resolve_runtime_type_spec(value, ctx.heap) else {
        return Ok((key, None));
    };
    match FullType::of_token(token, module_idx, NominalSpace::Type, ctx.modules) {
        Some(full) => Ok((key, Some(full))),
        None => Err(ExecutionResult::Crash(format!(
            "CALL_VIRT: malformed receiver TypeSpec token 0x{:08x}",
            token.0
        ))),
    }
}

/// Call what an implementation provides. The receiver is the first argument.
fn call_target(
    ctx: &mut ExecContext<'_>,
    target: DispatchTarget,
    r_dst: u16,
    r_obj: u16,
    r_base: u16,
    argc: u16,
) -> ExecutionResult {
    match target {
        DispatchTarget::Method {
            module_idx,
            method_idx,
        } => {
            let (reg_count, param_count) = match checked_method_register_count(
                "CALL_VIRT",
                ctx.modules,
                module_idx,
                method_idx,
            ) {
                Ok(reg_count) => reg_count,
                Err(message) => return ExecutionResult::Crash(message),
            };
            if let Err(message) =
                validate_method_param_count("CALL_VIRT", param_count, argc as usize)
            {
                return ExecutionResult::Crash(message);
            }
            if let Err(message) = validate_callee_register_capacity("CALL_VIRT", reg_count, argc, 0)
            {
                return ExecutionResult::Crash(message);
            }

            // Push callee frame immediately, then use split_at_mut for disjoint caller/callee access
            ctx.task
                .call_stack
                .push(crate::frame::CallFrame::with_pool_in_module(
                    ctx.pool, module_idx, method_idx, reg_count, r_dst,
                ));
            let stack_len = ctx.task.call_stack.len();
            let (bottom, top) = ctx.task.call_stack.split_at_mut(stack_len - 1);
            let caller = bottom.last().unwrap();
            let callee = &mut top[0];
            for i in 0..argc as usize {
                callee.registers[i] = caller.registers[r_base as usize + i];
            }

            if ctx.host.debug_enabled() {
                ctx.host
                    .on_function_enter(ctx.task.id, module_idx, method_idx as u32);
            }
            ExecutionResult::Continue
        }
        DispatchTarget::Intrinsic(id) => {
            let expected_param_count = intrinsic_param_count(id);
            if argc as usize != expected_param_count {
                return ExecutionResult::Crash(format!(
                    "CALL_VIRT: argument count {argc} does not match intrinsic parameter count {expected_param_count}"
                ));
            }
            intrinsics::execute_intrinsic(ctx, id, r_dst, r_obj, r_base, argc)
        }
    }
}

/// `a == b` where the code does not name the operator of a type: the one that the type
/// declares for itself, or else whether the two are the same.
fn exec_equality(ctx: &mut ExecContext<'_>, r_dst: u16, r_base: u16) -> ExecutionResult {
    let registers = &ctx.task.call_stack.last().unwrap().registers;
    let values = [0, 1].map(|at| match registers[r_base as usize + at] {
        Value::Ref(href) => match ctx.heap.get_object(href) {
            Ok(HeapObject::Boxed(inner)) => *inner,
            _ => Value::Ref(href),
        },
        value => value,
    });
    let mut types = [(u32::MAX, None), (u32::MAX, None)];
    for (found, value) in types.iter_mut().zip(values) {
        *found = match (runtime_type(ctx, value), value) {
            (Ok(found), _) => found,
            // One that is gone is still the same as itself.
            (Err(ExecutionResult::Crash(_)), Value::Entity(_)) => (u32::MAX, None),
            (Err(end), _) => return end,
        };
    }
    let mut own = None;
    let [(key, full), (other_key, other_full)] = &types;
    // `==` of `Crate<T>` is for two of the same type.
    let is_same =
        key == other_key && (full == other_full || !matches!(values[0], Value::Entity(_)));
    if is_same && *key != u32::MAX {
        own = match ctx.dispatch_table.own_equality(*key, full.as_ref()) {
            Ok(own) => own.copied(),
            Err(count) => {
                return ExecutionResult::Crash(format!(
                    "CALL_VIRT: {count} implementations of == for type_key=0x{:08x}",
                    key
                ));
            }
        };
    }
    if let Some(target) = own {
        return call_target(ctx, target, r_dst, r_base, r_base, 2);
    }
    let same = Value::Bool(values[0] == values[1]);
    ctx.task.call_stack.last_mut().unwrap().registers[r_dst as usize] = same;
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_call_extern(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    extern_idx: u32,
    r_base: u16,
    argc: u16,
) -> ExecutionResult {
    let caller_register_count = ctx.task.call_stack.last().unwrap().registers.len();
    if let Err(message) =
        validate_call_site_registers("CALL_EXTERN", caller_register_count, r_dst, r_base, argc)
    {
        return ExecutionResult::Crash(message);
    }

    let mut args = Vec::with_capacity(argc as usize);
    {
        let frame = ctx.task.call_stack.last().unwrap();
        for i in 0..argc as usize {
            args.push(frame.registers[r_base as usize + i]);
        }
    }

    if is_choice(ctx, extern_idx) {
        return exec_choice(ctx, r_dst, &args);
    }

    // The types of the entities, for their names. The host may answer later, so they come
    // before anything runs.
    let mut entity_types = Vec::new();
    for (i, v) in args.iter().enumerate() {
        if let Value::Entity(entity) = v {
            match entity_type(ctx, *entity) {
                Ok(Some(found)) => entity_types.push((i, found)),
                Ok(None) | Err(ExecutionResult::Crash(_)) => {}
                Err(end) => return end,
            }
        }
    }

    // Try Speaker contract dispatch for entity arguments before building display_args.
    // If an entity's type implements Speaker, speaker_name(self) is called synchronously
    // and the result used instead of the type name.
    let mut speaker_overrides: Vec<(usize, String)> = Vec::new();
    for (i, entity_type) in &entity_types {
        if let Some(name) = try_speaker_dispatch(
            args[*i],
            entity_type_key(entity_type),
            r_dst,
            ctx.task,
            ctx.modules,
            ctx.dispatch_table,
            ctx.heap,
            ctx.host,
            ctx.globals,
            ctx.next_request_id,
            ctx.entity_registry,
            ctx.pool,
            ctx.reflection,
        ) {
            speaker_overrides.push((*i, name));
        }
    }

    // Pre-resolve args to human-readable strings before issuing HostRequest.
    // Entity values use Speaker override if available, otherwise type name from TypeDefs.
    let display_args: Vec<String> = args
        .iter()
        .enumerate()
        .map(|(i, v)| {
            // Check for Speaker contract override first
            if let Some((_, name)) = speaker_overrides.iter().find(|(idx, _)| *idx == i) {
                return name.clone();
            }
            match v {
                Value::Int(n) => n.to_string(),
                Value::Float(f) => f.to_string(),
                Value::Bool(b) => b.to_string(),
                Value::Ref(href) => ctx
                    .heap
                    .read_string(*href)
                    .map(|s| s.to_string())
                    .unwrap_or_else(|_| "<ref>".to_string()),
                Value::Void => "void".to_string(),
                Value::Entity(e) => {
                    let known = entity_types.iter().find(|(at, _)| *at == i);
                    resolve_entity_display_name(*e, known.map(|(_, found)| found), ctx.modules)
                }
                Value::Component { entity, .. } => {
                    format!("<component of entity@{}>", entity.index)
                }
                Value::Struct { type_idx, .. } => format!("<struct@{}>", type_idx),
            }
        })
        .collect();

    let req_id = RequestId(*ctx.next_request_id);
    *ctx.next_request_id += 1;

    let req = crate::host::HostRequest::ExternCall {
        task_id: ctx.task.id,
        extern_idx,
        args,
        display_args,
    };

    // Try heap-aware dispatch first (for ImmediateWithHeap handlers)
    let response = if let Some(resp) = ctx.host.on_extern_call_with_heap(req_id, &req, ctx.heap) {
        resp
    } else {
        ctx.host.on_request(req_id, &req)
    };
    match response {
        crate::host::HostResponse::Value(val) => {
            let frame = ctx.task.call_stack.last_mut().unwrap();
            frame.registers[r_dst as usize] = val;
            ExecutionResult::Continue
        }
        crate::host::HostResponse::Confirmed => {
            let frame = ctx.task.call_stack.last_mut().unwrap();
            frame.registers[r_dst as usize] = Value::Void;
            ExecutionResult::Continue
        }
        crate::host::HostResponse::EntityHandle(eid) => {
            let frame = ctx.task.call_stack.last_mut().unwrap();
            frame.registers[r_dst as usize] = Value::Entity(eid);
            ExecutionResult::Continue
        }
        crate::host::HostResponse::Error(e) => {
            ExecutionResult::Crash(format!("extern call failed: {:?}", e))
        }
        other @ (crate::host::HostResponse::Entities(_)
        | crate::host::HostResponse::EntityType(_)) => {
            ExecutionResult::Crash(format!("the host answers a call with {other:?}"))
        }
        crate::host::HostResponse::Suspend => {
            // Park this task — the host will call Runtime::confirm() later.
            ctx.task.pending_request = Some((req_id, req));
            ctx.task.pending_r_dst = r_dst;
            ExecutionResult::Suspended(req_id)
        }
    }
}

/// Whether a call goes to the `choice` of spec 1.14.4, which takes any `ChoiceKind`.
fn is_choice(ctx: &ExecContext<'_>, extern_idx: u32) -> bool {
    let module = &ctx.modules[ctx.current_module_idx].module;
    let read = |offset| writ_module::heap::read_string(&module.string_heap, offset).ok();
    let row = (extern_idx & 0x00FF_FFFF).checked_sub(1);
    let Some(function) = row.and_then(|row| module.extern_defs.get(row as usize)) else {
        return false;
    };
    if read(function.name) != Some("choice") {
        return false;
    }
    let signature = writ_module::heap::read_blob(&module.blob_heap, function.signature);
    let signature = signature
        .ok()
        .map(writ_module::signature::decode_method_signature);
    let Some(Ok((params, _))) = signature else {
        return false;
    };
    let [TypeSignature::Named(contract)] = params[..] else {
        return false;
    };
    let row = contract.row_index().unwrap_or(0).wrapping_sub(1) as usize;
    let name = match TableId::from_u8(contract.table_id()) {
        Some(TableId::TypeRef) => module.type_refs.get(row).map(|row| row.name),
        Some(TableId::ContractDef) => module.contract_defs.get(row).map(|row| row.name),
        _ => None,
    };
    name.and_then(read) == Some("ChoiceKind")
}

/// Show a choice and give the number of the option that is selected, or `null`.
fn exec_choice(ctx: &mut ExecContext<'_>, r_dst: u16, args: &[Value]) -> ExecutionResult {
    // While the task waited, somebody may have changed the value. What was shown counts.
    let questions = &ctx.task.questions;
    let mut shown = questions.answered.iter().map(|(request, _)| request);
    let shown = shown.find(|request| matches!(request, HostRequest::Choice { .. }));
    let request = match shown {
        Some(request) if questions.run == ctx.task.instructions_executed => request.clone(),
        _ => {
            let value = args.first().copied().unwrap_or_default();
            match Reader::new(&*ctx.heap, ctx.modules).choice(value) {
                Ok((kind, options)) => HostRequest::Choice {
                    task_id: ctx.task.id,
                    kind,
                    options,
                },
                Err(message) => return ExecutionResult::Crash(message),
            }
        }
    };
    let HostRequest::Choice { options, .. } = &request else {
        unreachable!("only a choice is asked here")
    };
    let count = options.len();
    let selected = match or_end!(ask(ctx, request)) {
        HostResponse::Value(Value::Void) => Value::Void,
        HostResponse::Value(Value::Int(at)) if (0..count as i64).contains(&at) => {
            Value::Ref(super::objects::alloc_some(ctx.heap, Value::Int(at)))
        }
        HostResponse::Value(Value::Int(at)) => {
            return ExecutionResult::Crash(format!(
                "choice: the host selects option {at} of {count}"
            ));
        }
        HostResponse::Error(error) => {
            return ExecutionResult::Crash(format!("choice: {error:?}"));
        }
        other => {
            return ExecutionResult::Crash(format!("the host answers a choice with {other:?}"));
        }
    };
    ctx.task.call_stack.last_mut().unwrap().registers[r_dst as usize] = selected;
    ExecutionResult::Continue
}

pub(super) fn exec_new_delegate(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    method_idx: u32,
    r_target: u16,
) -> ExecutionResult {
    let caller_register_count = ctx.task.call_stack.last().unwrap().registers.len();
    let r_dst = match checked_register("NEW_DELEGATE", caller_register_count, r_dst, "destination")
    {
        Ok(r_dst) => r_dst,
        Err(message) => return ExecutionResult::Crash(message),
    };
    let r_target = match checked_register("NEW_DELEGATE", caller_register_count, r_target, "target")
    {
        Ok(r_target) => r_target,
        Err(message) => return ExecutionResult::Crash(message),
    };

    let (target_module_idx, method_idx) =
        match resolve_call_target(method_idx, ctx.modules, ctx.current_module_idx) {
            Ok(target) => target,
            Err(message) => return ExecutionResult::Crash(format!("NEW_DELEGATE: {message}")),
        };
    if let Err(message) =
        checked_delegate_method("NEW_DELEGATE", ctx.modules, target_module_idx, method_idx)
    {
        return ExecutionResult::Crash(message);
    }

    let target = {
        let frame = ctx.task.call_stack.last().unwrap();
        if matches!(frame.registers[r_target], Value::Void) {
            None
        } else {
            Some(frame.registers[r_target])
        }
    };
    if let Err(message) = validate_delegate_binding(
        "NEW_DELEGATE",
        ctx.modules,
        target_module_idx,
        method_idx,
        target.is_some(),
    ) {
        return ExecutionResult::Crash(message);
    }
    let href = ctx
        .heap
        .alloc_delegate(target_module_idx, method_idx, target);
    let frame = ctx.task.call_stack.last_mut().unwrap();
    frame.registers[r_dst] = Value::Ref(href);
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_call_indirect(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    r_delegate: u16,
    r_base: u16,
    argc: u16,
) -> ExecutionResult {
    let caller_register_count = ctx.task.call_stack.last().unwrap().registers.len();
    if let Err(message) =
        validate_call_site_registers("CALL_INDIRECT", caller_register_count, r_dst, r_base, argc)
    {
        return ExecutionResult::Crash(message);
    }
    let r_delegate = match checked_register(
        "CALL_INDIRECT",
        caller_register_count,
        r_delegate,
        "delegate",
    ) {
        Ok(r_delegate) => r_delegate,
        Err(message) => return ExecutionResult::Crash(message),
    };
    let delegate_ref =
        helpers::extract_ref(&ctx.task.call_stack.last().unwrap().registers[r_delegate]);
    let (target_module_idx, method_idx, target) = match ctx.heap.get_object(delegate_ref) {
        Ok(HeapObject::Delegate {
            module_idx,
            method_idx,
            target,
        }) => (*module_idx, *method_idx, *target),
        _ => return ExecutionResult::Crash("CALL_INDIRECT: not a delegate".into()),
    };

    let (reg_count, param_count) = match checked_delegate_method(
        "CALL_INDIRECT",
        ctx.modules,
        target_module_idx,
        method_idx,
    ) {
        Ok(reg_count) => reg_count,
        Err(message) => return ExecutionResult::Crash(message),
    };
    let implicit_argc = match validate_delegate_binding(
        "CALL_INDIRECT",
        ctx.modules,
        target_module_idx,
        method_idx,
        target.is_some(),
    ) {
        Ok(implicit_argc) => implicit_argc,
        Err(message) => return ExecutionResult::Crash(message),
    };
    let actual_param_count = argc as usize + implicit_argc;
    if let Err(message) =
        validate_method_param_count("CALL_INDIRECT", param_count, actual_param_count)
    {
        return ExecutionResult::Crash(message);
    }
    if let Err(message) =
        validate_callee_register_capacity("CALL_INDIRECT", reg_count, argc, implicit_argc)
    {
        return ExecutionResult::Crash(message);
    }

    // Push callee frame immediately, then use split_at_mut for disjoint caller/callee access
    ctx.task
        .call_stack
        .push(crate::frame::CallFrame::with_pool_in_module(
            ctx.pool,
            target_module_idx,
            method_idx,
            reg_count,
            r_dst,
        ));
    let stack_len = ctx.task.call_stack.len();
    let (bottom, top) = ctx.task.call_stack.split_at_mut(stack_len - 1);
    let caller = bottom.last().unwrap();
    let callee = &mut top[0];
    if let Some(target) = target {
        callee.registers[0] = target;
    }
    for i in 0..argc as usize {
        callee.registers[implicit_argc + i] = caller.registers[r_base as usize + i];
    }

    if ctx.host.debug_enabled() {
        ctx.host
            .on_function_enter(ctx.task.id, target_module_idx, method_idx as u32);
    }
    ExecutionResult::Continue
}

pub(super) fn validate_call_site_registers(
    opcode: &str,
    caller_register_count: usize,
    r_dst: u16,
    r_base: u16,
    argc: u16,
) -> Result<(), String> {
    checked_register(opcode, caller_register_count, r_dst, "destination")?;

    validate_argument_registers(opcode, caller_register_count, r_base, argc)
}

pub(super) fn validate_argument_registers(
    opcode: &str,
    caller_register_count: usize,
    r_base: u16,
    argc: u16,
) -> Result<(), String> {
    let start = r_base as usize;
    let end = start
        .checked_add(argc as usize)
        .ok_or_else(|| format!("{opcode}: argument register range overflow"))?;
    if end > caller_register_count {
        return Err(format!(
            "{opcode}: argument register range r{start}..r{end} exceeds caller register count {caller_register_count}"
        ));
    }

    Ok(())
}

fn checked_register(
    opcode: &str,
    register_count: usize,
    register: u16,
    role: &str,
) -> Result<usize, String> {
    let register = register as usize;
    if register >= register_count {
        return Err(format!(
            "{opcode}: {role} register r{register} exceeds caller register count {register_count}"
        ));
    }
    Ok(register)
}

pub(super) fn validate_callee_register_capacity(
    opcode: &str,
    callee_register_count: usize,
    argc: u16,
    implicit_argc: usize,
) -> Result<(), String> {
    let required = (argc as usize)
        .checked_add(implicit_argc)
        .ok_or_else(|| format!("{opcode}: callee register requirement overflow"))?;
    if required > callee_register_count {
        return Err(format!(
            "{opcode}: {required} arguments exceed callee register count {callee_register_count}"
        ));
    }
    Ok(())
}

pub(super) fn validate_method_param_count(
    opcode: &str,
    expected_param_count: usize,
    actual_param_count: usize,
) -> Result<(), String> {
    if actual_param_count != expected_param_count {
        return Err(format!(
            "{opcode}: argument count {actual_param_count} does not match MethodDef.param_count {expected_param_count}"
        ));
    }
    Ok(())
}

fn intrinsic_param_count(id: IntrinsicId) -> usize {
    match id {
        IntrinsicId::IntAdd
        | IntrinsicId::IntSub
        | IntrinsicId::IntMul
        | IntrinsicId::IntDiv
        | IntrinsicId::IntMod
        | IntrinsicId::IntEq
        | IntrinsicId::IntOrd
        | IntrinsicId::IntBitAnd
        | IntrinsicId::IntBitOr
        | IntrinsicId::FloatAdd
        | IntrinsicId::FloatSub
        | IntrinsicId::FloatMul
        | IntrinsicId::FloatDiv
        | IntrinsicId::FloatMod
        | IntrinsicId::FloatEq
        | IntrinsicId::FloatOrd
        | IntrinsicId::BoolEq
        | IntrinsicId::StringAdd
        | IntrinsicId::StringEq
        | IntrinsicId::StringOrd
        | IntrinsicId::StringIndexChar
        | IntrinsicId::StringIndexRange
        | IntrinsicId::ArraySlice
        | IntrinsicId::ArrayIndex
        | IntrinsicId::TypeImplements
        | IntrinsicId::FieldInfoGet => 2,
        IntrinsicId::ArrayIndexSet | IntrinsicId::FieldInfoSet | IntrinsicId::MethodInfoInvoke => 3,
        _ => 1,
    }
}

pub(super) fn checked_method_register_count(
    opcode: &str,
    modules: &[crate::loader::LoadedModule],
    module_idx: usize,
    method_idx: usize,
) -> Result<(usize, usize), String> {
    let module = modules
        .get(module_idx)
        .ok_or_else(|| format!("{opcode}: target module index {module_idx} out of range"))?;
    let method_def = module.module.method_defs.get(method_idx).ok_or_else(|| {
        format!("{opcode}: MethodDef index {method_idx} out of range in module {module_idx}")
    })?;
    if module.decoded_bodies.get(method_idx).is_none() {
        return Err(format!(
            "{opcode}: decoded method body index {method_idx} out of range in module {module_idx}"
        ));
    }
    let body = module.module.method_bodies.get(method_idx).ok_or_else(|| {
        format!("{opcode}: MethodBody index {method_idx} out of range in module {module_idx}")
    })?;
    let body_register_count = body.register_types.len();
    if method_def.reg_count as usize != body_register_count {
        return Err(format!(
            "{opcode}: MethodDef.reg_count {} does not match MethodBody register count {body_register_count} for method {method_idx} in module {module_idx}",
            method_def.reg_count
        ));
    }
    Ok((body_register_count, method_def.param_count as usize))
}

fn checked_delegate_method(
    opcode: &str,
    modules: &[crate::loader::LoadedModule],
    module_idx: usize,
    method_idx: usize,
) -> Result<(usize, usize), String> {
    let counts = checked_method_register_count(opcode, modules, module_idx, method_idx)?;
    let module = &modules[module_idx];
    let method = &module.module.method_defs[method_idx];
    if method.flags & writ_module::tables::METHOD_FLAG_INTRINSIC != 0 {
        return Err(format!(
            "{opcode}: MethodDef {method_idx} in module {module_idx} is runtime-intrinsic and has no delegate-callable IL body"
        ));
    }
    if module.decoded_bodies[method_idx].is_empty() {
        return Err(format!(
            "{opcode}: MethodDef {method_idx} in module {module_idx} has no executable bytecode body"
        ));
    }
    Ok(counts)
}

fn validate_delegate_binding(
    opcode: &str,
    modules: &[crate::loader::LoadedModule],
    module_idx: usize,
    method_idx: usize,
    has_target: bool,
) -> Result<usize, String> {
    let method = modules
        .get(module_idx)
        .and_then(|module| module.module.method_defs.get(method_idx))
        .ok_or_else(|| {
            format!("{opcode}: MethodDef index {method_idx} out of range in module {module_idx}")
        })?;
    let has_receiver =
        !method.owner.is_null() && method.flags & writ_module::tables::METHOD_FLAG_STATIC == 0;

    match (has_receiver, has_target) {
        (true, false) => Err(format!(
            "{opcode}: instance MethodDef {method_idx} in module {module_idx} requires a non-null delegate target"
        )),
        (false, true) => Err(format!(
            "{opcode}: static or top-level MethodDef {method_idx} in module {module_idx} requires a null delegate target"
        )),
        _ => Ok(usize::from(has_receiver)),
    }
}

#[inline]
pub(super) fn exec_tail_call(
    ctx: &mut ExecContext<'_>,
    method_idx: u32,
    r_base: u16,
    argc: u16,
) -> ExecutionResult {
    let caller_register_count = ctx.task.call_stack.last().unwrap().registers.len();
    if let Err(message) =
        validate_argument_registers("TAIL_CALL", caller_register_count, r_base, argc)
    {
        return ExecutionResult::Crash(message);
    }

    let (target_module_idx, method_idx) =
        match resolve_call_target(method_idx, ctx.modules, ctx.current_module_idx) {
            Ok(target) => target,
            Err(message) => return ExecutionResult::Crash(format!("TAIL_CALL: {message}")),
        };
    let (reg_count, param_count) = match checked_method_register_count(
        "TAIL_CALL",
        ctx.modules,
        target_module_idx,
        method_idx,
    ) {
        Ok(metadata) => metadata,
        Err(message) => return ExecutionResult::Crash(message),
    };
    if let Err(message) = validate_method_param_count("TAIL_CALL", param_count, argc as usize) {
        return ExecutionResult::Crash(message);
    }
    if let Err(message) = validate_callee_register_capacity("TAIL_CALL", reg_count, argc, 0) {
        return ExecutionResult::Crash(message);
    }

    let ends_children = super::unwind::ends_children(ctx.task);
    let frame = ctx.task.call_stack.last_mut().unwrap();
    let args = frame.registers[r_base as usize..][..argc as usize].to_vec();
    if ends_children || !frame.defer_stack.is_empty() {
        frame.ending = Some(Ending::TailCall {
            module_idx: target_module_idx,
            method_idx,
            reg_count,
            args,
        });
        return ExecutionResult::DeferComplete;
    }
    super::unwind::replace(frame, target_module_idx, method_idx, reg_count, &args);
    ExecutionResult::Continue
}

// ──── CALL_VIRT Helpers ───────────────────────────────────────────────

pub(super) fn resolve_call_target(
    token: u32,
    modules: &[crate::loader::LoadedModule],
    current_module_idx: usize,
) -> Result<(usize, usize), String> {
    let token = writ_module::MetadataToken(token);
    let row = token
        .row_index()
        .ok_or_else(|| "call to null method token".to_string())?
        - 1;

    match token.table_id() {
        7 => Ok((current_module_idx, row as usize)),
        8 => modules[current_module_idx]
            .resolved_refs
            .methods
            .get(&row)
            .map(|resolved| (resolved.module_idx, resolved.method_idx))
            .ok_or_else(|| format!("call to unresolved MethodRef row {}", row)),
        table => Err(format!(
            "call uses unsupported method token table {}",
            table
        )),
    }
}

/// Resolve a runtime value to its type_key for dispatch table lookup.
pub(super) fn resolve_runtime_type_key(
    val: Value,
    heap: &dyn crate::gc::GcHeap,
    modules: &[crate::loader::LoadedModule],
) -> u32 {
    match val {
        Value::Int(_) => find_type_key_by_name(modules, 0, "Int"),
        Value::Float(_) => find_type_key_by_name(modules, 0, "Float"),
        Value::Bool(_) => find_type_key_by_name(modules, 0, "Bool"),
        Value::Ref(href) => match heap.get_object(href) {
            Ok(HeapObject::String(_)) => find_type_key_by_name(modules, 0, "String"),
            Ok(HeapObject::Array { .. }) => find_type_key_by_name(modules, 0, "Array"),
            Ok(HeapObject::Struct { type_key, .. }) => *type_key,
            Ok(HeapObject::Enum { type_idx, .. }) => *type_idx,
            Ok(HeapObject::Boxed(inner)) => resolve_runtime_type_key(*inner, heap, modules),
            _ => u32::MAX,
        },
        Value::Entity(_) => find_type_key_by_name(modules, 0, "Entity"),
        Value::Component { type_key, .. } => type_key,
        Value::Void => u32::MAX,
        Value::Struct { href, .. } => match heap.get_object(href) {
            Ok(HeapObject::Struct { type_key, .. }) => *type_key,
            _ => u32::MAX,
        },
    }
}
/// Return the allocation-site TypeSpec retained on a generic class or struct.
fn resolve_runtime_type_spec(
    val: Value,
    heap: &dyn crate::gc::GcHeap,
) -> Option<(usize, writ_module::MetadataToken)> {
    let href = match val {
        Value::Ref(href) | Value::Struct { href, .. } => href,
        _ => return None,
    };
    match heap.get_object(href).ok()? {
        HeapObject::Struct {
            type_spec: Some((module_idx, token)),
            ..
        } => Some((*module_idx, writ_module::MetadataToken(*token))),
        HeapObject::Boxed(inner) => resolve_runtime_type_spec(*inner, heap),
        _ => None,
    }
}

/// Find a type_key by name in a specific module.
pub(super) fn find_type_key_by_name(
    modules: &[crate::loader::LoadedModule],
    mod_idx: usize,
    name: &str,
) -> u32 {
    if mod_idx >= modules.len() {
        return u32::MAX;
    }
    let module = &modules[mod_idx].module;
    for (idx, td) in module.type_defs.iter().enumerate() {
        if let Ok(td_name) = writ_module::heap::read_string(&module.string_heap, td.name)
            && td_name == name
        {
            return ((mod_idx as u32) << 16) | (idx as u32);
        }
    }
    u32::MAX
}

/// Resolve a contract_idx (from the instruction) to a global contract_key.
pub(super) fn resolve_contract_key_from_idx(
    contract_idx: u32,
    modules: &[crate::loader::LoadedModule],
    current_module_idx: usize,
) -> u32 {
    crate::type_specs::resolve_contract_key(
        current_module_idx,
        writ_module::MetadataToken(contract_idx),
        modules,
    )
}

/// The name of an entity for people, where its type gives no other: that of the type.
fn resolve_entity_display_name(
    entity: crate::value::EntityId,
    entity_type: Option<&crate::entity::EntityType>,
    modules: &[crate::loader::LoadedModule],
) -> String {
    let name = entity_type.and_then(|found| {
        let module = &modules.get(found.module_idx)?.module;
        let name = module.type_defs.get(found.type_def_idx)?.name;
        writ_module::heap::read_string(&module.string_heap, name).ok()
    });
    match name {
        Some(name) if !name.is_empty() => name.to_string(),
        _ => format!("<entity@{}>", entity.index),
    }
}

/// Try to resolve a Speaker contract display name for an entity via synchronous sub-execution.
///
/// Looks up the Speaker contract in the dispatch table for the entity's concrete type.
/// If found, pushes a call frame for `speaker_name(self)`, runs the VM loop until
/// the frame returns, and extracts the resulting string. Returns None if the entity's
/// type does not implement Speaker, or if the sub-call fails.
#[allow(clippy::too_many_arguments)]
fn try_speaker_dispatch(
    entity_val: Value,
    type_key: u32,
    r_dst: u16,
    task: &mut crate::task::Task,
    modules: &[crate::loader::LoadedModule],
    dispatch_table: &super::DispatchTable,
    heap: &mut dyn crate::gc::GcHeap,
    host: &mut dyn crate::host::RuntimeHost,
    globals: &mut crate::globals::Globals,
    next_request_id: &mut u32,
    entity_registry: &mut crate::entity::EntityRegistry,
    pool: &mut crate::frame::RegisterPool,
    reflection: &mut crate::reflection::ReflectionIndex,
) -> Option<String> {
    // Find Speaker contract key in module 0 (writ-runtime)
    let speaker_key = find_contract_key_by_name(modules, 0, "Speaker")?;

    // Look up Speaker::speaker_name (slot 0) in dispatch table
    let key = super::DispatchKey {
        type_key,
        contract_key: speaker_key,
        slot: 0,
        type_args_hash: 0,
    };
    let target = dispatch_table
        .get(&key)
        .or_else(|| dispatch_table.get_any(type_key, speaker_key, 0))?;

    let (target_module_idx, method_idx) = match target {
        super::DispatchTarget::Method {
            module_idx,
            method_idx,
        } => (*module_idx, *method_idx),
        _ => return None,
    };

    // Validate method exists
    let target_module = modules.get(target_module_idx)?;
    if method_idx >= target_module.decoded_bodies.len() {
        return None;
    }
    let reg_count = target_module.module.method_bodies[method_idx]
        .register_types
        .len();

    // Push speaker_name call frame with r_dst as return register
    let saved_depth = task.call_stack.len();
    task.call_stack
        .push(crate::frame::CallFrame::with_pool_in_module(
            pool,
            target_module_idx,
            method_idx,
            reg_count,
            r_dst,
        ));
    // Set self parameter (register 0) to the entity value
    if let Some(frame) = task.call_stack.last_mut() {
        if !frame.registers.is_empty() {
            frame.registers[0] = entity_val;
        }
    }

    // Run VM loop until the speaker_name frame returns
    while task.call_stack.len() > saved_depth {
        let result = super::execute_one(
            task,
            modules,
            target_module_idx,
            dispatch_table,
            heap,
            host,
            globals,
            next_request_id,
            entity_registry,
            pool,
            reflection,
        );
        let mut around = Surroundings {
            modules,
            root_module_idx: target_module_idx,
            host: &mut *host,
            next_request_id: &mut *next_request_id,
            entity_registry: &mut *entity_registry,
            pool: &mut *pool,
        };
        match result {
            super::ExecutionResult::DeferComplete => {}
            super::ExecutionResult::Crash(message) => {
                unwind::crash(task, &message, saved_depth, &mut around);
            }
            super::ExecutionResult::OutOfSteps => {
                let message = "the host allows no more instructions";
                unwind::crash(task, message, saved_depth, &mut around);
            }
            super::ExecutionResult::Suspended(_) if task.gives_up_question() => {
                let message = "a speaker name cannot wait for an answer of the host";
                unwind::crash(task, message, saved_depth, &mut around);
            }
            _ => continue,
        }
        if let Step::Unwound = unwind::go_on(task, saved_depth, &mut around) {
            return None;
        }
    }

    // Read result from caller frame's r_dst register
    let result_val = task
        .call_stack
        .last()
        .and_then(|f| f.registers.get(r_dst as usize))
        .copied();

    match result_val {
        Some(Value::Ref(href)) => heap.read_string(href).ok().map(|s| s.to_string()),
        _ => None,
    }
}

/// Find a contract_key by name in a specific module.
fn find_contract_key_by_name(
    modules: &[crate::loader::LoadedModule],
    mod_idx: usize,
    name: &str,
) -> Option<u32> {
    let module = &modules.get(mod_idx)?.module;
    for (idx, cd) in module.contract_defs.iter().enumerate() {
        if let Ok(cd_name) = writ_module::heap::read_string(&module.string_heap, cd.name) {
            if cd_name == name {
                return Some(((mod_idx as u32) << 16) | (idx as u32));
            }
        }
    }
    None
}
