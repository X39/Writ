use crate::entity::{ComponentType, ComponentValues, EntityState, EntityType};
use crate::frame::CallFrame;
use crate::full_type::FullType;
use crate::heap::HeapObject;
use crate::host::{HostRequest, HostResponse, RequestId};
use crate::loader::LoadedModule;
use crate::type_specs::{
    NominalSpace, is_any_entity, is_entity_type, is_full, resolve_type_location,
};
use crate::value::{EntityId, HeapRef, Value};
use writ_module::heap::{read_blob, read_string};
use writ_module::instruction::ArrayDefaultKind;
use writ_module::tables::{ComponentInit, ComponentSlotRow, FieldDefRow, TableId};
use writ_module::{HookKind, MetadataToken};

use super::calls::resolve_call_target;
use super::{ExecContext, ExecutionResult, helpers};

/// Gives the value, or ends the instruction: it crashes, or it waits for the host.
macro_rules! or_end {
    ($result:expr) => {
        match $result {
            Ok(value) => value,
            Err(end) => return end,
        }
    };
}
pub(super) use or_end;

// ── Questions to the host ──────────────────────────────────────

/// Ask the host for something that this instruction needs to go on.
///
/// If the host answers later, the task waits, and then the instruction runs again from the
/// start. It finds all answers that it had, so that nothing is asked or made twice. Until
/// its last question, an instruction must not change anything that it would change again.
pub(super) fn ask(
    ctx: &mut ExecContext<'_>,
    request: HostRequest,
) -> Result<HostResponse, ExecutionResult> {
    let run = ctx.task.instructions_executed;
    let questions = &mut ctx.task.questions;
    if questions.run != run {
        questions.run = run;
        questions.answered.clear();
    }
    let mut answered = questions.answered.iter();
    if let Some((_, answer)) = answered.find(|(asked, _)| *asked == request) {
        return Ok(answer.clone());
    }
    let id = RequestId(*ctx.next_request_id);
    *ctx.next_request_id += 1;
    match ctx.host.on_request(id, &request) {
        HostResponse::Suspend => {
            ctx.task.questions.waits = true;
            ctx.task.pending_request = Some((id, request));
            Err(ExecutionResult::Suspended(id))
        }
        answer => {
            let answered = &mut ctx.task.questions.answered;
            answered.push((request, answer.clone()));
            Ok(answer)
        }
    }
}

/// The type of a live entity. `None` for one without a type of its own in Writ. For one
/// that is gone it is a crash.
pub(super) fn entity_type(
    ctx: &mut ExecContext<'_>,
    entity: EntityId,
) -> Result<Option<EntityType>, ExecutionResult> {
    if let Some(entity_type) = ctx.entity_registry.entity_type(entity) {
        return Ok(Some(entity_type.clone()));
    }
    let task_id = Some(ctx.task.id);
    let answer = ask(ctx, HostRequest::EntityTypeOf { task_id, entity })?;
    type_of_answer(entity, answer, ctx.modules).map_err(ExecutionResult::Crash)
}

/// What the host says about the type of an entity.
pub(crate) fn type_of_answer(
    entity: EntityId,
    answer: HostResponse,
    modules: &[LoadedModule],
) -> Result<Option<EntityType>, String> {
    let EntityId {
        index, generation, ..
    } = entity;
    match answer {
        HostResponse::EntityType(None) => Ok(None),
        HostResponse::EntityType(Some(found)) if is_any_entity(&found, modules) => Ok(None),
        HostResponse::EntityType(Some(found)) if is_entity_type(&found, modules) => {
            if !is_full(&found, modules) {
                return Err(format!(
                    "the host gives entity {index}:{generation} a type without the right type arguments: {found:?}"
                ));
            }
            // Asked only about an entity whose fields the runtime does not have.
            field_defaults(&found, modules)?;
            Ok(Some(found))
        }
        HostResponse::EntityType(Some(found)) => Err(format!(
            "the host gives entity {index}:{generation} a type that is no entity type: {found:?}"
        )),
        HostResponse::Error(error) => Err(format!(
            "entity {index}:{generation} is not alive: {error:?}"
        )),
        other => Err(format!(
            "the host has to answer with the type of entity {index}:{generation}, not {other:?}"
        )),
    }
}

// ── Initial values ─────────────────────────────────────────────

/// A method of a loaded program: its module, and which one it is there.
type Method = (usize, usize);

/// The methods that give the script fields of an entity type their defaults. It is an
/// error if a field has none.
fn field_defaults(
    entity_type: &EntityType,
    modules: &[LoadedModule],
) -> Result<Vec<Method>, String> {
    let module = &modules[entity_type.module_idx].module;
    let fields = module.type_field_range(entity_type.type_def_idx);
    let default = |field: &FieldDefRow| {
        if !field.init.is_null() {
            return resolve_call_target(field.init.0, modules, entity_type.module_idx);
        }
        let name = |offset| read_string(&module.string_heap, offset).unwrap_or("?");
        let owner = name(module.type_defs[entity_type.type_def_idx].name);
        let field = name(field.name);
        Err(format!(
            "an entity of type `{owner}` can only be made with `new`, since its field `{field}` has no default"
        ))
    };
    module.field_defs[fields].iter().map(default).collect()
}

/// The components of an entity type, and for each of them the fields that start with a
/// value and the methods that give it.
fn component_defaults(
    entity_type: &EntityType,
    modules: &[LoadedModule],
) -> Result<Vec<(ComponentType, Vec<(usize, Method)>)>, String> {
    let owner = (entity_type.type_def_idx + 1) as u32;
    let owner = MetadataToken::new(TableId::TypeDef.as_u8(), owner);
    let loaded = &modules[entity_type.module_idx];
    let slots = loaded.module.component_slots.iter();
    let slots = slots.filter(|slot| slot.owner_entity == owner);
    let component = |slot: &ComponentSlotRow| {
        let token = slot.component_type;
        let (module_idx, type_def_idx) =
            resolve_type_location(entity_type.module_idx, token, modules)
                .ok_or_else(|| format!("the type 0x{:08x} of a component is not there", token.0))?;
        let values = read_blob(&loaded.module.blob_heap, slot.init).ok();
        let values = values.and_then(ComponentInit::decode);
        let values = values.ok_or("the initial values of a component are damaged")?;
        let value = |value: &ComponentInit| {
            let row = value.field.row_index().unwrap_or(0).checked_sub(1);
            let field = match (row, value.field.table_id()) {
                (Some(row), 5) => loaded.field_def_locations.get(row as usize).map(|field| {
                    (
                        entity_type.module_idx,
                        field.owner_type_idx,
                        field.field_offset,
                    )
                }),
                (Some(row), 6) => {
                    let field = loaded.resolved_refs.fields.get(&row);
                    field.map(|field| (field.module_idx, field.owner_type_idx, field.field_offset))
                }
                _ => None,
            };
            let place = match field {
                Some((module, owner, place)) if (module, owner) == (module_idx, type_def_idx) => {
                    place
                }
                _ => return Err("an initial value is for no field of its component".to_string()),
            };
            let method = resolve_call_target(value.method.0, modules, entity_type.module_idx)?;
            Ok((place, method))
        };
        let values: Result<_, String> = values.iter().map(value).collect();
        Ok((ComponentType::new(module_idx, type_def_idx), values?))
    };
    slots.map(component).collect()
}

/// Work out initial values. They are code of the script, so it runs like all other code,
/// and the instruction runs again when the next value is there. Whoever uses the values
/// has to clear `CallFrame::initial` once the instruction is done.
fn initial_values(
    ctx: &mut ExecContext<'_>,
    methods: &[Method],
) -> Result<Vec<Value>, ExecutionResult> {
    let frame = ctx.task.call_stack.last_mut().unwrap();
    let Some(&(module_idx, method_idx)) = methods.get(frame.initial.len()) else {
        return Ok(frame.initial.clone());
    };
    let bodies = &ctx.modules[module_idx].module.method_bodies;
    let Some(body) = bodies.get(method_idx) else {
        let message = "the method of an initial value has no body";
        return Err(ExecutionResult::Crash(message.into()));
    };
    frame.pc -= 1;
    let registers = body.register_types.len();
    let frame = CallFrame::new_in_module(module_idx, method_idx, registers, INITIAL_VALUE_SINK);
    ctx.task.call_stack.push(frame);
    Err(ExecutionResult::Continue)
}

/// The script fields of an entity. One that the host made gets them when a script uses
/// them for the first time.
pub(super) fn fields_of(
    ctx: &mut ExecContext<'_>,
    entity: EntityId,
) -> Result<HeapRef, ExecutionResult> {
    let fields = match ctx.entity_registry.fields(entity) {
        Some(fields) => fields,
        None => {
            let found = entity_type(ctx, entity)?;
            let methods = found
                .as_ref()
                .map(|found| field_defaults(found, ctx.modules));
            let methods = methods.transpose().map_err(ExecutionResult::Crash)?;
            let (Some(found), Some(methods)) = (found, methods.filter(|all| !all.is_empty()))
            else {
                let EntityId {
                    index, generation, ..
                } = entity;
                let message = format!("entity {index}:{generation} has no script fields");
                return Err(ExecutionResult::Crash(message));
            };
            let values = initial_values(ctx, &methods)?;
            let fields = ctx.heap.alloc_struct_initialized(u32::MAX, None, values);
            ctx.entity_registry.adopt(entity, found, fields);
            fields
        }
    };
    ctx.task.call_stack.last_mut().unwrap().initial.clear();
    Ok(fields)
}

/// The methods of `component_defaults` in their order.
fn methods_of(components: &[(ComponentType, Vec<(usize, Method)>)]) -> Vec<Method> {
    let values = components.iter().flat_map(|(_, values)| values);
    values.map(|(_, method)| *method).collect()
}

/// The components with the values that these methods gave.
fn with_values(
    components: Vec<(ComponentType, Vec<(usize, Method)>)>,
    values: &[Value],
) -> Vec<ComponentValues> {
    let mut values = values.iter();
    let with_values = |(component, fields): (ComponentType, Vec<(usize, Method)>)| {
        let places = fields.iter().map(|(place, _)| *place);
        let fields = places.zip(values.by_ref().copied()).collect();
        ComponentValues { component, fields }
    };
    components.into_iter().map(with_values).collect()
}

/// Have the host make an entity. Until `init`, it is pending.
fn spawn(
    ctx: &mut ExecContext<'_>,
    entity_type: EntityType,
    fields: Vec<Value>,
    components: Vec<ComponentValues>,
) -> Result<EntityId, ExecutionResult> {
    let request = HostRequest::EntitySpawn {
        task_id: ctx.task.id,
        entity_type: entity_type.clone(),
        fields: fields.clone(),
        components,
    };
    let entity = match ask(ctx, request)? {
        HostResponse::EntityHandle(entity) | HostResponse::Value(Value::Entity(entity)) => entity,
        HostResponse::Error(error) => {
            let message = format!("the host cannot make the entity: {error:?}");
            return Err(ExecutionResult::Crash(message));
        }
        other => {
            let message =
                format!("the host has to answer with the handle of the new entity, not {other:?}");
            return Err(ExecutionResult::Crash(message));
        }
    };
    // GET_OR_CREATE comes here again if it had to wait in `init`.
    if ctx.entity_registry.state(entity).is_none() {
        let fields =
            (!fields.is_empty()).then(|| ctx.heap.alloc_struct_initialized(u32::MAX, None, fields));
        let maker = ctx.task.id;
        ctx.entity_registry
            .begin_spawn(entity, entity_type, fields, maker);
    }
    Ok(entity)
}

/// A pending entity is complete: the host hears of it, and `on create` runs.
fn init(ctx: &mut ExecContext<'_>, entity: EntityId) -> Result<(), ExecutionResult> {
    let entity_type = ctx.entity_registry.pending_type(entity);
    let entity_type =
        entity_type.map_err(|error| ExecutionResult::Crash(format!("InitEntity: {error}")))?;
    let task_id = ctx.task.id;
    if let HostResponse::Error(error) = ask(ctx, HostRequest::InitEntity { task_id, entity })? {
        ctx.entity_registry.end(entity);
        let message = format!("InitEntity failed: {error:?}");
        return Err(ExecutionResult::Crash(message));
    }
    ctx.entity_registry.commit_init(entity);
    run_hook(ctx, &entity_type, HookKind::Create, entity);
    Ok(())
}

/// The `on finalize` of an entity type, if it declares one.
pub(crate) fn finalize_hook(
    entity_type: Option<&EntityType>,
    modules: &[LoadedModule],
) -> Option<Method> {
    let entity_type = entity_type?;
    let hooks = &modules[entity_type.module_idx].finalize_hooks;
    let hook = hooks.get(entity_type.type_def_idx).copied().flatten()?;
    Some((entity_type.module_idx, hook))
}

/// Start a lifecycle hook, if the type declares it.
fn run_hook(ctx: &mut ExecContext<'_>, entity_type: &EntityType, kind: HookKind, entity: EntityId) {
    let module = &ctx.modules[entity_type.module_idx].module;
    if let Some(hook) = module.type_hook_index(entity_type.type_def_idx, kind) {
        let value = Value::Entity(entity);
        push_hook_frame(ctx.task, entity_type.module_idx, hook, module, value);
    }
}

// ── Entity Instructions ────────────────────────────────────────

pub(super) fn exec_spawn_entity(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    type_idx: u32,
    field_count: u16,
    r_base: u16,
) -> ExecutionResult {
    let (entity_type, expected_field_count) = match resolve_entity_type(ctx, type_idx) {
        Ok(resolved) => resolved,
        Err(error) => return ExecutionResult::Crash(format!("SpawnEntity: {error}")),
    };
    let (r_dst, fields) = match collect_entity_constructor_fields(
        ctx,
        "SpawnEntity",
        r_dst,
        field_count,
        r_base,
        expected_field_count,
    ) {
        Ok(validated) => validated,
        Err(error) => return ExecutionResult::Crash(error),
    };
    let components =
        or_end!(component_defaults(&entity_type, ctx.modules).map_err(ExecutionResult::Crash));
    let values = or_end!(initial_values(ctx, &methods_of(&components)));
    let components = with_values(components, &values);
    let entity = or_end!(spawn(ctx, entity_type, fields, components));
    let frame = ctx.task.call_stack.last_mut().unwrap();
    frame.initial.clear();
    frame.registers[r_dst] = Value::Entity(entity);
    ExecutionResult::Continue
}

fn collect_entity_constructor_fields(
    ctx: &ExecContext<'_>,
    opcode: &str,
    r_dst: u16,
    field_count: u16,
    r_base: u16,
    expected_field_count: usize,
) -> Result<(usize, Vec<Value>), String> {
    let registers = &ctx
        .task
        .call_stack
        .last()
        .ok_or_else(|| format!("{opcode}: task has no active call frame"))?
        .registers;
    let r_dst = r_dst as usize;
    if r_dst >= registers.len() {
        return Err(format!(
            "{opcode}: destination register r{r_dst} exceeds caller register count {}",
            registers.len()
        ));
    }
    if field_count as usize != expected_field_count {
        return Err(format!(
            "{opcode}: field count {} does not match TypeDef field count {expected_field_count}",
            field_count
        ));
    }
    if field_count == 0 {
        return Ok((r_dst, Vec::new()));
    }
    let start = r_base as usize;
    let end = start
        .checked_add(field_count as usize)
        .ok_or_else(|| format!("{opcode}: field register range overflow"))?;
    if end > registers.len() {
        return Err(format!(
            "{opcode}: field register range r{start}..r{end} exceeds caller register count {}",
            registers.len()
        ));
    }
    Ok((r_dst, registers[start..end].to_vec()))
}

pub(super) fn exec_init_entity(ctx: &mut ExecContext<'_>, r_entity: u16) -> ExecutionResult {
    let frame = match ctx.task.call_stack.last() {
        Some(frame) => frame,
        None => {
            return ExecutionResult::Crash("INIT_ENTITY: task has no active call frame".into());
        }
    };
    let entity_value = match frame.registers.get(r_entity as usize) {
        Some(value) => value,
        None => {
            return ExecutionResult::Crash(format!(
                "INIT_ENTITY: entity register r{r_entity} is out of range for frame with {} registers",
                frame.registers.len()
            ));
        }
    };
    let entity_id = helpers::extract_entity(entity_value);

    // SPAWN_ENTITY installed the script fields. Only the life of the entity begins here.
    or_end!(init(ctx, entity_id));
    ExecutionResult::Continue
}

pub(super) fn exec_destroy_entity(ctx: &mut ExecContext<'_>, r_entity: u16) -> ExecutionResult {
    let entity =
        helpers::extract_entity(&ctx.task.call_stack.last().unwrap().registers[r_entity as usize]);

    // The second time, `on destroy` is done.
    let state = ctx.entity_registry.state(entity);
    if state == Some(EntityState::Destroying) {
        let task_id = ctx.task.id;
        let answer = or_end!(ask(ctx, HostRequest::DestroyEntity { task_id, entity }));
        ctx.entity_registry.end(entity);
        if let HostResponse::Error(error) = answer {
            let message = format!("the host cannot destroy the entity: {error:?}");
            return ExecutionResult::Crash(message);
        }
        return ExecutionResult::Continue;
    }
    if state == Some(EntityState::Pending) {
        return ExecutionResult::Crash("DestroyEntity: the entity is not alive yet".into());
    }
    if state == Some(EntityState::Destroyed) {
        return ExecutionResult::Crash("DestroyEntity: the entity is destroyed already".into());
    }

    let entity_type = or_end!(entity_type(ctx, entity));
    // DESTROY_ENTITY runs again after the hook.
    ctx.task.call_stack.last_mut().unwrap().pc -= 1;
    let finalizes = finalize_hook(entity_type.as_ref(), ctx.modules).is_some();
    ctx.entity_registry
        .begin_destroy(entity, entity_type.clone(), finalizes);
    if let Some(entity_type) = entity_type {
        run_hook(ctx, &entity_type, HookKind::Destroy, entity);
    }
    ExecutionResult::Continue
}

fn resolve_entity_type(
    ctx: &ExecContext<'_>,
    type_idx: u32,
) -> Result<(EntityType, usize), String> {
    let token = MetadataToken(type_idx);
    let of = ctx.current_module_idx;
    let full = FullType::of_token(token, of, NominalSpace::Type, ctx.modules);
    let Some(FullType::Named {
        module_idx,
        type_def_idx,
        args,
    }) = full
    else {
        return Err(format!(
            "type token 0x{type_idx:08x} did not resolve to a TypeDef"
        ));
    };
    let module = &ctx.modules[module_idx].module;
    let type_def = module
        .type_defs
        .get(type_def_idx)
        .ok_or_else(|| format!("resolved TypeDef row {} is out of range", type_def_idx + 1))?;
    if writ_module::TypeDefKind::from_u8(type_def.kind) != Some(writ_module::TypeDefKind::Entity) {
        return Err(format!(
            "resolved TypeDef row {} is not an entity",
            type_def_idx + 1
        ));
    }
    let entity_type = EntityType::new(module_idx, type_def_idx).with_args(args);
    if !is_full(&entity_type, ctx.modules) {
        return Err(format!(
            "the entity type 0x{type_idx:08x} has not the right type arguments"
        ));
    }
    let field_count = helpers::get_type_field_count(module, type_def_idx)?;
    Ok((entity_type, field_count))
}

pub(super) fn exec_get_component(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    r_entity: u16,
    comp_type_idx: u32,
    optional: bool,
) -> ExecutionResult {
    let entity =
        helpers::extract_entity(&ctx.task.call_stack.last().unwrap().registers[r_entity as usize]);
    let token = MetadataToken(comp_type_idx);
    let component = resolve_type_location(ctx.current_module_idx, token, ctx.modules);
    let Some((module_idx, type_def_idx)) = component else {
        let message = format!("the component type 0x{comp_type_idx:08x} is not there");
        return ExecutionResult::Crash(message);
    };
    let component = ComponentType::new(module_idx, type_def_idx);
    let request = HostRequest::GetComponent {
        task_id: ctx.task.id,
        entity,
        component: component.clone(),
        optional,
    };
    let missing = |reason: &str| {
        let module = &ctx.modules[module_idx].module;
        let name = read_string(&module.string_heap, module.type_defs[type_def_idx].name);
        let (index, generation) = (entity.index, entity.generation);
        let name = name.unwrap_or("?");
        ExecutionResult::Crash(format!(
            "entity {index}:{generation} has no component `{name}`{reason}"
        ))
    };
    let found = match or_end!(ask(ctx, request)) {
        HostResponse::Value(Value::Void) if optional => Value::Void,
        HostResponse::Value(Value::Void) => return missing(""),
        HostResponse::Error(error) => return missing(&format!(": {error:?}")),
        HostResponse::Value(_) | HostResponse::EntityHandle(_) | HostResponse::Confirmed => {
            let type_key = component.key();
            let value = Value::Component { entity, type_key };
            match optional {
                true => Value::Ref(super::objects::alloc_some(ctx.heap, value)),
                false => value,
            }
        }
        other => {
            return ExecutionResult::Crash(format!("the host answers for a component: {other:?}"));
        }
    };
    ctx.task.call_stack.last_mut().unwrap().registers[r_dst as usize] = found;
    ExecutionResult::Continue
}

pub(super) fn exec_get_or_create(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    type_idx: u32,
) -> ExecutionResult {
    let resolved = resolve_entity_type(ctx, type_idx).and_then(|(entity_type, _)| {
        let fields = field_defaults(&entity_type, ctx.modules)?;
        let components = component_defaults(&entity_type, ctx.modules)?;
        Ok((entity_type, fields, components))
    });
    let (entity_type, fields, components) = match resolved {
        Ok(resolved) => resolved,
        Err(error) => return ExecutionResult::Crash(format!("GetOrCreate: {error}")),
    };
    if !ctx
        .entity_registry
        .begin_singleton(&entity_type, ctx.task.id)
    {
        ctx.task.call_stack.last_mut().unwrap().pc -= 1;
        return ExecutionResult::WaitForSingleton;
    }
    // The initial values are other code, so after them the host is asked once more.
    let found = or_end!(find(ctx, Some(entity_type.clone())));
    let at = ctx.task.call_stack.len() - 1;
    if let Some(entity) = found.first() {
        ctx.entity_registry.end_singleton(&entity_type);
        let frame = &mut ctx.task.call_stack[at];
        frame.initial.clear();
        frame.registers[r_dst as usize] = Value::Entity(*entity);
        return ExecutionResult::Continue;
    }
    let mut methods = fields;
    let field_count = methods.len();
    methods.extend(methods_of(&components));
    let mut fields = or_end!(initial_values(ctx, &methods));
    let values = fields.split_off(field_count);
    let components = with_values(components, &values);
    let entity = or_end!(spawn(ctx, entity_type.clone(), fields, components));
    ctx.task.call_stack[at].registers[r_dst as usize] = Value::Entity(entity);
    or_end!(init(ctx, entity));
    ctx.entity_registry.end_singleton(&entity_type);
    ctx.task.call_stack[at].initial.clear();
    ExecutionResult::Continue
}

/// Ask the host for the live entities of a type, or for all.
fn find(
    ctx: &mut ExecContext<'_>,
    entity_type: Option<EntityType>,
) -> Result<Vec<EntityId>, ExecutionResult> {
    let request = HostRequest::FindEntities {
        task_id: ctx.task.id,
        entity_type,
    };
    match ask(ctx, request)? {
        HostResponse::Entities(found) => Ok(found),
        other => Err(ExecutionResult::Crash(format!(
            "the host has to answer with the entities of a type, not {other:?}"
        ))),
    }
}

pub(super) fn exec_find_all(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    type_idx: u32,
) -> ExecutionResult {
    let entity_type = match resolve_entity_type(ctx, type_idx) {
        Ok((entity_type, _)) => entity_type,
        Err(error) => return ExecutionResult::Crash(format!("FindAll: {error}")),
    };
    let entity_type = (!is_any_entity(&entity_type, ctx.modules)).then_some(entity_type);
    let found = or_end!(find(ctx, entity_type));
    let default_kind = ArrayDefaultKind::NullReference.operand();
    let array = ctx.heap.alloc_array(default_kind);
    if let Ok(HeapObject::Array { elements, .. }) = ctx.heap.get_object_mut(array) {
        elements.extend(found.into_iter().map(Value::Entity));
    }
    ctx.task.call_stack.last_mut().unwrap().registers[r_dst as usize] = Value::Ref(array);
    ExecutionResult::Continue
}

pub(super) fn exec_entity_is_alive(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    r_entity: u16,
) -> ExecutionResult {
    let value = ctx.task.call_stack.last().unwrap().registers[r_entity as usize];
    let alive = match value {
        Value::Entity(entity) => {
            let task_id = ctx.task.id;
            match or_end!(ask(ctx, HostRequest::EntityAlive { task_id, entity })) {
                HostResponse::Value(Value::Bool(alive)) => alive,
                other => {
                    return ExecutionResult::Crash(format!(
                        "the host has to answer whether the entity exists, not {other:?}"
                    ));
                }
            }
        }
        _ => false,
    };
    ctx.task.call_stack.last_mut().unwrap().registers[r_dst as usize] = Value::Bool(alive);
    ExecutionResult::Continue
}

// ──── Lifecycle Hook Helpers ──────────────────────────────────────────

/// A sentinel return_register value meaning "discard the return value".
///
/// Lifecycle hook frames (on_create, on_destroy) do not return meaningful values.
pub(super) const HOOK_RETURN_SINK: u16 = u16::MAX;

/// A sentinel return_register value meaning "one more value for `CallFrame::initial`".
pub(crate) const INITIAL_VALUE_SINK: u16 = u16::MAX - 1;

/// Push a lifecycle hook call frame onto the task's call stack.
pub(super) fn push_hook_frame(
    task: &mut crate::task::Task,
    module_idx: usize,
    hook_method_idx: usize,
    module: &writ_module::Module,
    entity_handle: Value,
) {
    let reg_count = if hook_method_idx < module.method_bodies.len() {
        module.method_bodies[hook_method_idx].register_types.len()
    } else {
        1
    };
    let reg_count = reg_count.max(1);
    let mut frame = crate::frame::CallFrame::new_in_module(
        module_idx,
        hook_method_idx,
        reg_count,
        HOOK_RETURN_SINK,
    );
    frame.registers[0] = entity_handle;
    task.call_stack.push(frame);
}
