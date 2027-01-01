//! What belongs to the state, and how it is written. `read` reads the same in the same order.

use rustc_hash::{FxHashMap, FxHashSet};
use writ_module::{HookKind, TypeDefKind};

use super::{FORMAT, MARK, SaveError, checksum, module_name};
use crate::entity::{ComponentType, EntityState, EntityType};
use crate::frame::CallFrame;
use crate::full_type::FullType;
use crate::gc::collect_value_refs;
use crate::heap::HeapObject;
use crate::host::{HostError, HostRequest, HostResponse, RuntimeHost};
use crate::loader::LoadedModule;
use crate::runtime::Runtime;
use crate::shown::{Shown, ShownValue};
use crate::task::{SuspendReason, Task, TaskState};
use crate::value::{EntityId, HeapRef, TaskId, Value, unpack_task_id};

pub(super) fn save<H: RuntimeHost>(runtime: &Runtime<H>) -> Result<Vec<u8>, SaveError> {
    check(runtime)?;
    let mut held = vec![];
    for value in runtime.host.held_values() {
        collect_value_refs(&value, &mut held);
    }
    if !held.is_empty() {
        return Err(SaveError::HostHoldsObjects);
    }

    let scheduler = &runtime.scheduler;
    let heap = runtime.heap.as_ref();
    let (tasks, objects) = kept(runtime)?;
    let numbers = objects.iter().zip(0..);
    let mut out = Writer {
        bytes: MARK.to_vec(),
        objects: numbers.map(|(object, number)| (*object, number)).collect(),
    };
    out.u16(FORMAT);
    out.list(runtime.digests().iter().zip(&runtime.domain.modules));
    for (digest, loaded) in runtime.digests().iter().zip(&runtime.domain.modules) {
        let name = module_name(loaded);
        let digest = digest.ok_or_else(|| SaveError::Module(name.clone()))?;
        out.text(&name);
        out.bytes.extend(digest.to_le_bytes());
    }
    out.bool(runtime.uses_gc);
    out.u32(runtime.next_request_id);
    out.u32(scheduler.next_task_index);

    out.list(&objects);
    for object in &objects {
        let object = heap.get_object(*object);
        out.object(object.map_err(|_| SaveError::LostObject)?);
    }
    let mut finalizable: Vec<_> = heap.finalizable();
    finalizable.sort_by_key(|object| heap.birth(*object));
    out.list(&finalizable);
    finalizable
        .into_iter()
        .for_each(|object| out.reference(object));

    for globals in &scheduler.globals.values {
        globals.iter().for_each(|value| out.value(value));
    }
    out.reflection(runtime);

    let mut entities: Vec<_> = scheduler.entity_registry.entities.iter().collect();
    entities.retain(|(_, slot)| !is_over(scheduler, slot.finalizer));
    entities.sort_by_key(|(entity, _)| (entity.index, entity.generation));
    out.list(&entities);
    for (entity, slot) in entities {
        out.entity(*entity);
        out.bool(slot.state == EntityState::Destroyed);
        out.option(&slot.entity_type, Writer::entity_type);
        out.option(&slot.fields, |out, fields| out.reference(*fields));
    }

    out.list(&tasks);
    for id in &tasks {
        out.task(&scheduler.tasks[id], runtime.user_module_idx);
    }
    let mut waiters: Vec<_> = scheduler.join_waiters.iter().collect();
    waiters.retain(|(_, waiters)| !waiters.is_empty());
    waiters.sort_by_key(|(target, _)| target.index);
    out.list(&waiters);
    for (target, waiters) in waiters {
        out.u32(target.index);
        out.list(waiters);
        for (waiter, register) in waiters {
            out.u32(waiter.index);
            out.u16(*register);
        }
    }
    out.list(&scheduler.ready_queue);
    for task in &scheduler.ready_queue {
        out.u32(task.index);
    }

    let sum = checksum(&out.bytes);
    out.bytes.extend(sum.to_le_bytes());
    Ok(out.bytes)
}

/// Whether the state can be saved at all.
fn check<H: RuntimeHost>(runtime: &Runtime<H>) -> Result<(), SaveError> {
    let modules = &runtime.domain.modules;
    for loaded in modules {
        let module = &loaded.module;
        for (at, type_def) in module.type_defs.iter().enumerate() {
            let hooks = [HookKind::Serialize, HookKind::Deserialize];
            if hooks
                .iter()
                .any(|&kind| module.type_hook_index(at, kind).is_some())
            {
                let name = writ_module::heap::read_string(&module.string_heap, type_def.name);
                return Err(SaveError::Hook(name.unwrap_or("?").to_string()));
            }
        }
    }
    let scheduler = &runtime.scheduler;
    let mut tasks: Vec<_> = scheduler.tasks.values().collect();
    tasks.retain(|task| !task.is_done());
    tasks.sort_by_key(|task| task.id.index);
    for task in &tasks {
        if let Some((request, _)) = task.pending_request {
            return Err(SaveError::RequestOpen(request));
        }
        if let Some(
            SuspendReason::Breakpoint { .. }
            | SuspendReason::DebugStep { .. }
            | SuspendReason::CrashPending { .. },
        ) = task.suspend_reason
        {
            return Err(SaveError::Debugger);
        }
    }
    for task in &tasks {
        let ends = task.call_stack.iter().any(|frame| frame.ending.is_some());
        if ends || task.waits_for_children || task.crash_info.is_some() {
            return Err(SaveError::HandlerRuns);
        }
        let root = runtime.user_module_idx;
        let changes = |frame: &CallFrame| changes_entity(frame, root, modules);
        let asks_for_change = task.answers().iter().any(|(request, _)| {
            matches!(
                request,
                HostRequest::InitEntity { .. } | HostRequest::DestroyEntity { .. }
            )
        });
        if asks_for_change || task.destroys.is_some() || task.call_stack.iter().any(changes) {
            return Err(SaveError::EntityChanges);
        }
    }
    let registry = &scheduler.entity_registry;
    let between = [EntityState::Pending, EntityState::Destroying];
    let mut entities = registry.entities.values();
    if registry.has_singletons() || entities.any(|slot| between.contains(&slot.state)) {
        return Err(SaveError::EntityChanges);
    }
    Ok(())
}

/// Whether a call runs the `on create` or the `on destroy` of an entity.
pub(super) fn changes_entity(frame: &CallFrame, root: usize, modules: &[LoadedModule]) -> bool {
    let module = &modules[frame.module_idx.unwrap_or(root)].module;
    let Some(method) = module.method_defs.get(frame.method_idx) else {
        return false;
    };
    let hook = HookKind::from_flags(method.flags);
    let owner = method.owner.row_index().unwrap_or(0) as usize;
    let owner = owner
        .checked_sub(1)
        .and_then(|row| module.type_defs.get(row));
    matches!(hook, HookKind::Create | HookKind::Destroy)
        && owner.is_some_and(|owner| TypeDefKind::from_u8(owner.kind) == Some(TypeDefKind::Entity))
}

/// Whether there was such a task, and it is done.
fn is_over(scheduler: &crate::scheduler::Scheduler, task: Option<TaskId>) -> bool {
    let task = task.map(|task| scheduler.tasks.get(&task));
    task.is_some_and(|task| task.is_none_or(Task::is_done))
}

/// The tasks that belong to the state, in the order of their numbers, and the objects, in
/// the order in which they were made.
fn kept<H: RuntimeHost>(runtime: &Runtime<H>) -> Result<(Vec<TaskId>, Vec<HeapRef>), SaveError> {
    let scheduler = &runtime.scheduler;
    let mut found = Found {
        tasks: &scheduler.tasks,
        seen_tasks: FxHashSet::default(),
        new_tasks: vec![],
        seen_objects: FxHashSet::default(),
        new_objects: vec![],
    };
    for task in scheduler.tasks.values() {
        // The host can still ask how the tasks ended that it has started.
        if !task.is_done() || (task.parent_id.is_none() && !task.is_finalizer) {
            found.task(task.id);
        }
    }
    let globals = scheduler.globals.values.iter().flatten();
    globals.for_each(|value| found.value(value));
    for slot in scheduler.entity_registry.entities.values() {
        if let (Some(fields), false) = (slot.fields, is_over(scheduler, slot.finalizer)) {
            found.object(fields);
        }
    }
    let mut roots = runtime.heap.finalizable();
    runtime.reflection.collect_roots(&mut roots);
    roots.into_iter().for_each(|object| found.object(object));

    loop {
        if let Some(task) = found.new_tasks.pop() {
            scheduler.tasks[&task].for_each_value(|value| found.value(value));
        } else if let Some(object) = found.new_objects.pop() {
            let object = runtime.heap.get_object(object);
            let object = object.map_err(|_| SaveError::LostObject)?;
            object.values().iter().for_each(|value| found.value(value));
        } else {
            break;
        }
    }
    let mut tasks: Vec<_> = found.seen_tasks.into_iter().collect();
    tasks.sort_by_key(|task| task.index);
    let mut objects: Vec<_> = found.seen_objects.into_iter().collect();
    objects.sort_by_key(|object| runtime.heap.birth(*object));
    Ok((tasks, objects))
}

struct Found<'a> {
    tasks: &'a FxHashMap<TaskId, Task>,
    seen_tasks: FxHashSet<TaskId>,
    new_tasks: Vec<TaskId>,
    seen_objects: FxHashSet<HeapRef>,
    new_objects: Vec<HeapRef>,
}

impl Found<'_> {
    fn task(&mut self, task: TaskId) {
        if self.seen_tasks.insert(task) {
            self.new_tasks.push(task);
        }
    }

    fn object(&mut self, object: HeapRef) {
        if self.seen_objects.insert(object) {
            self.new_objects.push(object);
        }
    }

    fn value(&mut self, value: &Value) {
        match value {
            Value::Ref(object) | Value::Struct { href: object, .. } => self.object(*object),
            // The handle of a task looks like any other number.
            Value::Int(_) => {
                let task = unpack_task_id(value).filter(|task| self.tasks.contains_key(task));
                task.into_iter().for_each(|task| self.task(task));
            }
            _ => {}
        }
    }
}

struct Writer {
    bytes: Vec<u8>,
    /// The places of the objects in the bytes.
    objects: FxHashMap<HeapRef, u32>,
}

impl Writer {
    fn u8(&mut self, number: u8) {
        self.bytes.push(number);
    }

    fn u16(&mut self, number: u16) {
        self.bytes.extend(number.to_le_bytes());
    }

    fn u32(&mut self, number: u32) {
        self.bytes.extend(number.to_le_bytes());
    }

    fn u64(&mut self, number: u64) {
        self.bytes.extend(number.to_le_bytes());
    }

    /// The number of a module, of a row in one of its tables or of an instruction.
    fn index(&mut self, index: usize) {
        self.u32(index as u32);
    }

    fn bool(&mut self, value: bool) {
        self.u8(value.into());
    }

    fn text(&mut self, text: &str) {
        self.index(text.len());
        self.bytes.extend(text.as_bytes());
    }

    /// How many of them follow.
    fn list(&mut self, all: impl IntoIterator<IntoIter: ExactSizeIterator>) {
        self.index(all.into_iter().len());
    }

    fn option<T>(&mut self, value: &Option<T>, write: impl FnOnce(&mut Self, &T)) {
        self.bool(value.is_some());
        if let Some(value) = value {
            write(self, value);
        }
    }

    fn entity(&mut self, entity: EntityId) {
        self.u32(entity.index);
        self.u32(entity.generation);
    }

    fn reference(&mut self, object: HeapRef) {
        self.u32(self.objects[&object]);
    }

    fn values(&mut self, values: &[Value]) {
        self.list(values);
        values.iter().for_each(|value| self.value(value));
    }

    fn value(&mut self, value: &Value) {
        match value {
            Value::Void => self.u8(0),
            Value::Int(number) => {
                self.u8(1);
                self.u64(*number as u64);
            }
            Value::Float(number) => {
                self.u8(2);
                self.u64(number.to_bits());
            }
            Value::Bool(value) => self.u8(3 + u8::from(*value)),
            Value::Ref(object) => {
                self.u8(5);
                self.reference(*object);
            }
            Value::Entity(entity) => {
                self.u8(6);
                self.entity(*entity);
            }
            Value::Component { entity, type_key } => {
                self.u8(7);
                self.entity(*entity);
                self.u32(*type_key);
            }
            Value::Struct { type_idx, href } => {
                self.u8(8);
                self.u32(*type_idx);
                self.reference(*href);
            }
        }
    }

    fn object(&mut self, object: &HeapObject) {
        match object {
            HeapObject::String(text) => {
                self.u8(0);
                self.text(text);
            }
            HeapObject::Struct {
                type_key,
                type_spec,
                fields,
            } => {
                self.u8(1);
                self.u32(*type_key);
                self.option(type_spec, |out, (module_idx, token)| {
                    out.index(*module_idx);
                    out.u32(*token);
                });
                self.values(fields);
            }
            HeapObject::Array {
                default_kind,
                elements,
            } => {
                self.u8(2);
                self.u32(*default_kind);
                self.values(elements);
            }
            HeapObject::Delegate {
                module_idx,
                method_idx,
                target,
            } => {
                self.u8(3);
                self.index(*module_idx);
                self.index(*method_idx);
                self.option(target, Self::value);
            }
            HeapObject::Enum {
                type_idx,
                tag,
                fields,
            } => {
                self.u8(4);
                self.u32(*type_idx);
                self.u16(*tag);
                self.values(fields);
            }
            HeapObject::Boxed(value) => {
                self.u8(5);
                self.value(value);
            }
        }
    }

    /// The descriptions that were made so far. A script can compare them, and can have them
    /// without `typeof`, so they stay the same objects.
    fn reflection<H: RuntimeHost>(&mut self, runtime: &Runtime<H>) {
        let index = &runtime.reflection;
        let modules = runtime.domain.modules.len();
        let mut types: Vec<_> = index.type_cache.iter().collect();
        types.sort_by_key(|(key, _)| **key);
        self.list(&types);
        for (&(module_idx, row), object) in types {
            // The numbers of built-in types and of types with arguments count down from
            // the highest one, which is not the same on every machine.
            let from_end = usize::MAX - row;
            let (kind, row) = match module_idx >= modules {
                true if from_end == 1 => (3, 0),
                true => (2, row),
                false if row > usize::MAX / 2 => (1, from_end - 1),
                false => (0, row),
            };
            self.u8(kind);
            self.index(if kind >= 2 { 0 } else { module_idx });
            self.index(row);
            self.reference(*object);
        }
        let pairs = [
            &index.field_cache,
            &index.method_cache,
            &index.param_cache,
            &index.contract_info_cache,
        ];
        for cache in pairs {
            let mut entries: Vec<_> = cache.iter().collect();
            entries.sort_by_key(|(key, _)| **key);
            self.list(&entries);
            for (&(module_idx, row), object) in entries {
                self.index(module_idx);
                self.index(row);
                self.reference(*object);
            }
        }
        let attributes = [
            &index.attr_cache,
            &index.method_attr_cache,
            &index.field_attr_cache,
        ];
        for cache in attributes {
            let mut entries: Vec<_> = cache.iter().collect();
            entries.sort_by_key(|(key, _)| **key);
            self.list(&entries);
            for (&(module_idx, row, ordinal), object) in entries {
                self.index(module_idx);
                self.index(row);
                self.index(ordinal);
                self.reference(*object);
            }
        }
    }

    fn task(&mut self, task: &Task, root: usize) {
        self.u32(task.id.index);
        self.option(&task.parent_id, |out, parent| out.u32(parent.index));
        self.u8(match task.state {
            TaskState::Ready | TaskState::Running => 0,
            TaskState::Suspended => 1,
            TaskState::Completed => 2,
            TaskState::Cancelled => 3,
        });
        if task.is_done() {
            self.bool(task.cancelled);
            self.option(&task.return_value, Self::value);
            self.option(&task.crash_info, |out, crash| {
                out.text(&crash.message);
                out.list(&crash.stack_trace);
                for frame in &crash.stack_trace {
                    out.index(frame.module_idx);
                    out.index(frame.method_idx);
                    out.index(frame.pc);
                    out.u32(frame.line);
                    out.u32(frame.column);
                }
            });
            return;
        }
        self.u32(task.atomic_depth);
        self.u64(task.instructions_executed);
        self.bool(task.is_finalizer);
        self.option(&task.finalizes, |out, entity| out.entity(*entity));
        self.option(&task.questions.failed, |out, why| out.text(why));
        self.list(task.answers());
        for (request, answer) in task.answers() {
            self.request(request);
            self.answer(answer);
        }
        self.list(&task.call_stack);
        for frame in &task.call_stack {
            self.index(frame.module_idx.unwrap_or(root));
            self.index(frame.method_idx);
            self.index(frame.pc);
            self.u16(frame.return_register);
            self.values(&frame.registers);
            self.list(&frame.defer_stack);
            frame.defer_stack.iter().for_each(|&pc| self.index(pc));
            self.values(&frame.initial);
        }
    }

    /// What an instruction has asked that will run again. The task is the one that asks.
    fn request(&mut self, request: &HostRequest) {
        match request {
            HostRequest::Choice { kind, options, .. } => {
                self.u8(0);
                self.shown(kind);
                self.list(options);
                options.iter().for_each(|option| self.shown(option));
            }
            HostRequest::EntitySpawn {
                entity_type,
                fields,
                components,
                ..
            } => {
                self.u8(1);
                self.entity_type(entity_type);
                self.values(fields);
                self.list(components);
                for one in components {
                    self.component(&one.component);
                    self.list(&one.fields);
                    for (place, value) in &one.fields {
                        self.index(*place);
                        self.value(value);
                    }
                }
            }
            HostRequest::FindEntities { entity_type, .. } => {
                self.u8(2);
                self.option(entity_type, Self::entity_type);
            }
            HostRequest::EntityAlive { entity, .. } => {
                self.u8(3);
                self.entity(*entity);
            }
            HostRequest::EntityTypeOf { entity, .. } => {
                self.u8(4);
                self.entity(*entity);
            }
            HostRequest::FieldRead {
                entity,
                component,
                field,
                ..
            } => {
                self.u8(5);
                self.entity(*entity);
                self.component(component);
                self.index(*field);
            }
            HostRequest::FieldWrite {
                entity,
                component,
                field,
                value,
                ..
            } => {
                self.u8(6);
                self.entity(*entity);
                self.component(component);
                self.index(*field);
                self.value(value);
            }
            HostRequest::GetComponent {
                entity,
                component,
                optional,
                ..
            } => {
                self.u8(7);
                self.entity(*entity);
                self.component(component);
                self.bool(*optional);
            }
            HostRequest::InitEntity { .. }
            | HostRequest::DestroyEntity { .. }
            | HostRequest::ExternCall { .. }
            | HostRequest::Join { .. } => {
                unreachable!("`check` refuses the first two, and no instruction repeats the others")
            }
        }
    }

    fn answer(&mut self, answer: &HostResponse) {
        match answer {
            HostResponse::Value(value) => {
                self.u8(0);
                self.value(value);
            }
            HostResponse::EntityHandle(entity) => {
                self.u8(1);
                self.entity(*entity);
            }
            HostResponse::Entities(entities) => {
                self.u8(2);
                self.list(entities);
                entities.iter().for_each(|entity| self.entity(*entity));
            }
            HostResponse::EntityType(found) => {
                self.u8(3);
                self.option(found, Self::entity_type);
            }
            HostResponse::Confirmed => self.u8(4),
            HostResponse::Error(HostError::NotSupported(why)) => {
                self.u8(5);
                self.text(why);
            }
            HostResponse::Error(HostError::Failed(why)) => {
                self.u8(6);
                self.text(why);
            }
            HostResponse::Suspend => self.u8(7),
        }
    }

    fn component(&mut self, component: &ComponentType) {
        self.index(component.module_idx);
        self.index(component.type_def_idx);
    }

    fn entity_type(&mut self, entity_type: &EntityType) {
        self.index(entity_type.module_idx);
        self.index(entity_type.type_def_idx);
        self.types(&entity_type.args);
    }

    fn types(&mut self, types: &[FullType]) {
        self.list(types);
        types.iter().for_each(|one| self.full_type(one));
    }

    fn full_type(&mut self, full: &FullType) {
        match full {
            FullType::Void => self.u8(0),
            FullType::Int => self.u8(1),
            FullType::Float => self.u8(2),
            FullType::Bool => self.u8(3),
            FullType::String => self.u8(4),
            FullType::Entity => self.u8(5),
            FullType::Named {
                module_idx,
                type_def_idx: row,
                args,
            } => {
                self.u8(6);
                self.index(*module_idx);
                self.index(*row);
                self.types(args);
            }
            FullType::Contract {
                module_idx,
                contract_def_idx: row,
                args,
            } => {
                self.u8(7);
                self.index(*module_idx);
                self.index(*row);
                self.types(args);
            }
            FullType::Array(element) => {
                self.u8(8);
                self.full_type(element);
            }
            FullType::Function { params, ret } => {
                self.u8(9);
                self.types(params);
                self.full_type(ret);
            }
            FullType::Parameter(number) => {
                self.u8(10);
                self.u16(*number);
            }
        }
    }

    fn shown(&mut self, shown: &Shown) {
        self.text(&shown.type_name);
        self.option(&shown.type_args, |out, names| {
            out.list(names);
            names.iter().for_each(|name| out.text(name));
        });
        self.list(&shown.fields);
        for (name, value) in &shown.fields {
            self.text(name);
            self.shown_value(value);
        }
    }

    fn shown_value(&mut self, value: &ShownValue) {
        match value {
            ShownValue::Null => self.u8(0),
            ShownValue::Int(number) => {
                self.u8(1);
                self.u64(*number as u64);
            }
            ShownValue::Float(number) => {
                self.u8(2);
                self.u64(number.to_bits());
            }
            ShownValue::Bool(value) => self.u8(3 + u8::from(*value)),
            ShownValue::String(text) => {
                self.u8(5);
                self.text(text);
            }
            ShownValue::Entity(entity) => {
                self.u8(6);
                self.entity(*entity);
            }
            ShownValue::Object(shown) => {
                self.u8(7);
                self.shown(shown);
            }
            ShownValue::Variant {
                type_name,
                variant,
                name,
                values,
            } => {
                self.u8(8);
                self.text(type_name);
                self.u16(*variant);
                self.text(name);
                self.list(values);
                values.iter().for_each(|value| self.shown_value(value));
            }
            ShownValue::Array(values) => {
                self.u8(9);
                self.list(values);
                values.iter().for_each(|value| self.shown_value(value));
            }
            ShownValue::Opaque => self.u8(10),
        }
    }
}
