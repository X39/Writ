//! Reads what `write` has written, and believes none of it.
//!
//! Every number is checked before it is used, and a list grows only with the bytes that are
//! there. So damaged bytes end in an error, and need no more memory than their length
//! allows.

use rustc_hash::FxHashSet;
use writ_module::heap::read_string;
use writ_module::instruction::{ArrayDefaultKind, Instruction};

use super::write::changes_entity;
use super::{FORMAT, MARK, Program, RestoreError, checksum, module_name};
use crate::dispatch::INITIAL_VALUE_SINK;
use crate::entity::{ComponentType, ComponentValues, EntitySlot, EntityState, EntityType};
use crate::error::{CrashInfo, StackFrame};
use crate::frame::CallFrame;
use crate::full_type::FullType;
use crate::gc::GcHeap;
use crate::heap::HeapObject;
use crate::host::{HostError, HostRequest, HostResponse, RuntimeHost};
use crate::loader::LoadedModule;
use crate::reflection::ReflectionIndex;
use crate::runtime::Runtime;
use crate::scheduler::Scheduler;
use crate::shown::{Shown, ShownValue};
use crate::task::{Task, TaskState};
use crate::type_specs::{is_entity_type, is_full};
use crate::value::{EntityId, HeapRef, TaskId, Value};

/// Deeper than any type or shown value that the runtime makes (64 and 128).
const MAX_DEPTH: usize = 200;
/// How many structs there can be in the `mut` fields of a struct, and how deep: all of them
/// are copied with it.
const MAX_COPIES: u32 = 1 << 20;
const MAX_COPY_DEPTH: u32 = 250;

type Result<T> = std::result::Result<T, RestoreError>;

fn sure(holds: bool) -> Result<()> {
    holds.then_some(()).ok_or(RestoreError::Damaged)
}

/// Give a runtime that has just loaded its modules the state in these bytes.
pub(super) fn restore<H: RuntimeHost>(runtime: &mut Runtime<H>, bytes: &[u8]) -> Result<()> {
    let (body, sum) = bytes.split_last_chunk::<8>().ok_or(RestoreError::Damaged)?;
    let mut from = Reader {
        bytes: body,
        modules: &runtime.domain.modules,
        root: runtime.user_module_idx,
        objects: 0,
        heap: runtime.heap.as_mut(),
    };
    // What another version writes after its number is up to that version.
    if from.take(MARK.len())? != MARK || from.u16()? != FORMAT {
        return Err(RestoreError::OtherFormat);
    }
    sure(checksum(body) == u64::from_le_bytes(*sum))?;
    let program = || Program::new(&runtime.domain.modules);
    from.same_modules(&runtime.program.get_or_init(program).digests)?;
    if from.bool()? != runtime.uses_gc {
        return Err(RestoreError::OtherHeap);
    }
    // Close to their end, these numbers could run over.
    let high = u32::MAX - (1 << 20);
    let next_request_id = from.u32()?;
    let mut scheduler = Scheduler::new();
    scheduler.next_task_index = from.u32()?;
    sure(next_request_id < high && scheduler.next_task_index < high)?;

    from.heap()?;
    for loaded in from.modules {
        let globals = loaded.module.global_defs.iter();
        let globals: Result<_> = globals.map(|_| from.value()).collect();
        scheduler.globals.values.push(globals?);
    }
    let reflection = from.reflection()?;
    from.entities(&mut scheduler)?;
    from.tasks(&mut scheduler)?;
    sure(from.bytes.is_empty())?;

    runtime.next_request_id = next_request_id;
    runtime.scheduler = scheduler;
    runtime.reflection = reflection;
    Ok(())
}

struct Reader<'a> {
    bytes: &'a [u8],
    modules: &'a [LoadedModule],
    root: usize,
    /// How many objects there are. All of them are in the heap after `heap`.
    objects: u32,
    heap: &'a mut dyn GcHeap,
}

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8]> {
        let (taken, rest) = self
            .bytes
            .split_at_checked(count)
            .ok_or(RestoreError::Damaged)?;
        self.bytes = rest;
        Ok(taken)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let (taken, rest) = self
            .bytes
            .split_first_chunk()
            .ok_or(RestoreError::Damaged)?;
        self.bytes = rest;
        Ok(*taken)
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(u8::from_le_bytes(self.array()?))
    }

    fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.array()?))
    }

    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.array()?))
    }

    fn index(&mut self) -> Result<usize> {
        Ok(self.u32()? as usize)
    }

    fn index_below(&mut self, count: usize) -> Result<usize> {
        let index = self.index()?;
        sure(index < count)?;
        Ok(index)
    }

    fn bool(&mut self) -> Result<bool> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(RestoreError::Damaged),
        }
    }

    fn text(&mut self) -> Result<String> {
        let count = self.index()?;
        let text = std::str::from_utf8(self.take(count)?);
        text.map(str::to_string).map_err(|_| RestoreError::Damaged)
    }

    /// Everything in a list takes at least one byte, so the bytes end before the memory.
    fn list<T>(&mut self, mut read: impl FnMut(&mut Self) -> Result<T>) -> Result<Vec<T>> {
        let count = self.index()?;
        sure(count <= self.bytes.len())?;
        let mut all = vec![];
        for _ in 0..count {
            all.push(read(self)?);
        }
        Ok(all)
    }

    fn option<T>(&mut self, read: impl FnOnce(&mut Self) -> Result<T>) -> Result<Option<T>> {
        self.bool()?.then(|| read(self)).transpose()
    }

    // ── Places in the program ──────────────────────────────────

    fn same_modules(&mut self, loaded: &[Option<u128>]) -> Result<()> {
        let saved = self.list(|from| Ok((from.text()?, u128::from_le_bytes(from.array()?))))?;
        for at in 0..saved.len().max(loaded.len()) {
            let saved = saved.get(at);
            if saved.map(|(_, digest)| *digest) != loaded.get(at).copied().flatten() {
                let name = match saved {
                    Some((name, _)) => name.clone(),
                    None => module_name(&self.modules[at]),
                };
                return Err(RestoreError::OtherModule { name });
            }
        }
        sure(saved.len() == loaded.len())
    }

    fn module(&mut self) -> Result<usize> {
        self.index_below(self.modules.len())
    }

    fn type_def(&mut self) -> Result<(usize, usize)> {
        let module_idx = self.module()?;
        let count = self.modules[module_idx].module.type_defs.len();
        Ok((module_idx, self.index_below(count)?))
    }

    /// A method that has code.
    fn method(&mut self) -> Result<(usize, usize)> {
        let module_idx = self.module()?;
        let count = self.modules[module_idx].decoded_bodies.len();
        Ok((module_idx, self.index_below(count)?))
    }

    /// The key of a type: its module in the upper half, and its row in the lower one. The
    /// fields of an entity are an object without a type.
    fn type_key(&mut self) -> Result<u32> {
        let key = self.u32()?;
        let module = self.modules.get((key >> 16) as usize);
        let row = (key & 0xffff) as usize;
        let is_there = module.is_some_and(|loaded| row < loaded.module.type_defs.len());
        sure(is_there || key == u32::MAX)?;
        Ok(key)
    }

    fn component(&mut self) -> Result<ComponentType> {
        let (module_idx, type_def_idx) = self.type_def()?;
        Ok(ComponentType::new(module_idx, type_def_idx))
    }

    fn entity_type(&mut self, depth: usize) -> Result<EntityType> {
        let (module_idx, type_def_idx) = self.type_def()?;
        let args = self.list(|from| from.full_type(depth))?;
        let found = EntityType::new(module_idx, type_def_idx).with_args(args);
        sure(is_entity_type(&found, self.modules) && is_full(&found, self.modules))?;
        Ok(found)
    }

    fn full_type(&mut self, depth: usize) -> Result<FullType> {
        sure(depth < MAX_DEPTH)?;
        let depth = depth + 1;
        Ok(match self.u8()? {
            0 => FullType::Void,
            1 => FullType::Int,
            2 => FullType::Float,
            3 => FullType::Bool,
            4 => FullType::String,
            5 => FullType::Entity,
            6 => {
                let (module_idx, type_def_idx) = self.type_def()?;
                FullType::Named {
                    module_idx,
                    type_def_idx,
                    args: self.list(|from| from.full_type(depth))?,
                }
            }
            7 => {
                let module_idx = self.module()?;
                let count = self.modules[module_idx].module.contract_defs.len();
                FullType::Contract {
                    module_idx,
                    contract_def_idx: self.index_below(count)?,
                    args: self.list(|from| from.full_type(depth))?,
                }
            }
            8 => FullType::Array(Box::new(self.full_type(depth)?)),
            9 => FullType::Function {
                params: self.list(|from| from.full_type(depth))?,
                ret: Box::new(self.full_type(depth)?),
            },
            10 => FullType::Parameter(self.u16()?),
            _ => return Err(RestoreError::Damaged),
        })
    }

    // ── Values and objects ─────────────────────────────────────

    fn entity(&mut self) -> Result<EntityId> {
        Ok(EntityId::new(self.u32()?, self.u32()?))
    }

    fn reference(&mut self) -> Result<HeapRef> {
        let object = self.u32()?;
        sure(object < self.objects)?;
        Ok(HeapRef(object))
    }

    /// An object that has fields.
    fn fields(&mut self) -> Result<HeapRef> {
        let object = self.reference()?;
        let found = self.heap.get_object(object);
        sure(matches!(found, Ok(HeapObject::Struct { .. })))?;
        Ok(object)
    }

    fn values(&mut self) -> Result<Vec<Value>> {
        self.list(Self::value)
    }

    /// A value outside of the heap.
    fn value(&mut self) -> Result<Value> {
        let value = self.value_in_heap()?;
        if let Value::Struct { href, .. } = value {
            let found = self.heap.get_object(href);
            sure(matches!(found, Ok(HeapObject::Struct { .. })))?;
        }
        Ok(value)
    }

    /// A value in an object. What it refers to may not be there yet.
    fn value_in_heap(&mut self) -> Result<Value> {
        Ok(match self.u8()? {
            0 => Value::Void,
            1 => Value::Int(self.u64()? as i64),
            2 => Value::Float(f64::from_bits(self.u64()?)),
            3 => Value::Bool(false),
            4 => Value::Bool(true),
            5 => Value::Ref(self.reference()?),
            6 => Value::Entity(self.entity()?),
            7 => {
                let entity = self.entity()?;
                let type_key = self.type_key()?;
                sure(type_key != u32::MAX)?;
                Value::Component { entity, type_key }
            }
            8 => Value::Struct {
                type_idx: self.u32()?,
                href: self.reference()?,
            },
            _ => return Err(RestoreError::Damaged),
        })
    }

    fn heap(&mut self) -> Result<()> {
        // An object can name a later one, so their number is needed first.
        let before = self.bytes;
        self.objects = self.u32()?;
        self.bytes = before;
        let objects = self.list(Self::object)?;
        check_structs(&objects, self.modules)?;
        // The heap is empty, so each object gets the number that it had in the bytes.
        for object in objects {
            self.allocate(object);
        }
        let mut last = None;
        for object in self.list(Self::reference)? {
            sure(last.replace(object.0).is_none_or(|last| last < object.0))?;
            self.heap.mark_finalizable(object);
        }
        Ok(())
    }

    fn object(&mut self) -> Result<HeapObject> {
        Ok(match self.u8()? {
            0 => HeapObject::String(self.text()?),
            1 => HeapObject::Struct {
                type_key: self.type_key()?,
                type_spec: self.option(|from| Ok((from.module()?, from.u32()?)))?,
                fields: self.list(Self::value_in_heap)?,
            },
            2 => {
                let default_kind = self.u32()?;
                sure(ArrayDefaultKind::from_operand(default_kind).is_some())?;
                HeapObject::Array {
                    default_kind,
                    elements: self.list(Self::value_in_heap)?,
                }
            }
            3 => {
                let (module_idx, method_idx) = self.method()?;
                HeapObject::Delegate {
                    module_idx,
                    method_idx,
                    target: self.option(Self::value_in_heap)?,
                }
            }
            4 => HeapObject::Enum {
                type_idx: self.type_key()?,
                tag: self.u16()?,
                fields: self.list(Self::value_in_heap)?,
            },
            5 => HeapObject::Boxed(self.value_in_heap()?),
            _ => return Err(RestoreError::Damaged),
        })
    }

    fn allocate(&mut self, object: HeapObject) {
        let heap = &mut self.heap;
        match object {
            HeapObject::String(text) => heap.alloc_string(&text),
            HeapObject::Struct {
                type_key,
                type_spec,
                fields,
            } => heap.alloc_struct_initialized(type_key, type_spec, fields),
            HeapObject::Array {
                default_kind,
                elements,
            } => {
                let array = heap.alloc_array(default_kind);
                if let Ok(HeapObject::Array {
                    elements: place, ..
                }) = heap.get_object_mut(array)
                {
                    *place = elements;
                }
                array
            }
            HeapObject::Delegate {
                module_idx,
                method_idx,
                target,
            } => heap.alloc_delegate(module_idx, method_idx, target),
            HeapObject::Enum {
                type_idx,
                tag,
                fields,
            } => heap.alloc_enum(type_idx, tag, fields),
            HeapObject::Boxed(value) => heap.alloc_boxed(value),
        };
    }

    // ── What the runtime knows ─────────────────────────────────

    fn reflection(&mut self) -> Result<ReflectionIndex> {
        let mut index = ReflectionIndex::new();
        for (key, object) in self.list(Self::described_type)? {
            index.type_cache.insert(key, object);
            index.type_reverse.insert(object, key);
        }
        for (key, object) in self.list(Self::row)? {
            let fields = &self.modules[key.0].field_def_locations;
            let field = fields.get(key.1).ok_or(RestoreError::Damaged)?;
            let place = (key.0, field.owner_type_idx, field.field_offset);
            index.field_cache.insert(key, object);
            index.field_reverse.insert(object, place);
        }
        for (key, object) in self.list(Self::row)? {
            sure(key.1 < self.modules[key.0].module.method_defs.len())?;
            index.method_cache.insert(key, object);
            index.method_reverse.insert(object, key);
        }
        index.param_cache.extend(self.list(Self::row)?);
        index.contract_info_cache.extend(self.list(Self::row)?);
        for cache in [
            &mut index.attr_cache,
            &mut index.method_attr_cache,
            &mut index.field_attr_cache,
        ] {
            cache.extend(self.list(|from| {
                let (module_idx, row) = (from.module()?, from.index()?);
                Ok(((module_idx, row, from.index()?), from.fields()?))
            })?);
        }
        Ok(index)
    }

    fn described_type(&mut self) -> Result<((usize, usize), HeapRef)> {
        let kind = self.u8()?;
        let (module_idx, row) = (self.module()?, self.index()?);
        let module = &self.modules[module_idx].module;
        let key = match kind {
            0 if row < module.type_defs.len() => (module_idx, row),
            1 if row < module.type_specs.len() => (module_idx, usize::MAX - 1 - row),
            2 if row < 4 => (usize::MAX, row),
            3 => (usize::MAX, usize::MAX - 1),
            _ => return Err(RestoreError::Damaged),
        };
        Ok((key, self.fields()?))
    }

    /// A row of a table, and the object that describes it.
    fn row(&mut self) -> Result<((usize, usize), HeapRef)> {
        Ok(((self.module()?, self.index()?), self.fields()?))
    }

    fn entities(&mut self, scheduler: &mut Scheduler) -> Result<()> {
        let entities = self.list(|from| {
            let entity = from.entity()?;
            let finalizes = from.bool()?;
            let slot = EntitySlot {
                state: match finalizes {
                    true => EntityState::Destroyed,
                    false => EntityState::Alive,
                },
                maker: None,
                entity_type: from.option(|from| from.entity_type(0))?,
                fields: from.option(Self::fields)?,
                finalizes,
                finalizer: None,
            };
            sure(slot.entity_type.is_some() && (finalizes || slot.fields.is_some()))?;
            Ok((entity, slot))
        })?;
        let count = entities.len();
        let registry = &mut scheduler.entity_registry;
        registry.entities = entities.into_iter().collect();
        sure(registry.entities.len() == count)
    }

    // ── Tasks ──────────────────────────────────────────────────

    fn tasks(&mut self, scheduler: &mut Scheduler) -> Result<()> {
        for task in self.list(Self::task)? {
            let id = task.id;
            sure(id.index < scheduler.next_task_index)?;
            // A parent is older than its child, so there are no circles.
            if let Some(parent) = task.parent_id {
                sure(parent.index < id.index)?;
                if !task.is_done() {
                    let parent = scheduler.tasks.get_mut(&parent);
                    let parent = parent.filter(|parent| !parent.is_done());
                    let parent = parent.ok_or(RestoreError::Damaged)?;
                    parent.scoped_children.push(id);
                }
            }
            if let Some(entity) = task.finalizes {
                let slot = scheduler.entity_registry.entities.get_mut(&entity);
                let slot = slot.filter(|slot| slot.finalizes && slot.finalizer.is_none());
                slot.ok_or(RestoreError::Damaged)?.finalizer = Some(id);
            }
            if task.forgotten {
                scheduler.forgotten.push(id);
            }
            sure(scheduler.tasks.insert(id, task).is_none())?;
        }

        let mut waiting = FxHashSet::default();
        let waiters = self.list(|from| {
            let target = TaskId::new(from.u32()?, 0);
            let waiters = from.list(|from| Ok((TaskId::new(from.u32()?, 0), from.u16()?)))?;
            Ok((target, waiters))
        })?;
        for (target, waiters) in waiters {
            let target_task = scheduler.tasks.get(&target);
            sure(target_task.is_some_and(|task| !task.is_done()))?;
            for (waiter, register) in &waiters {
                let task = scheduler.tasks.get(waiter).ok_or(RestoreError::Damaged)?;
                let frame = task.call_stack.last().ok_or(RestoreError::Damaged)?;
                sure(task.state == TaskState::Suspended && waiting.insert(*waiter))?;
                sure((*register as usize) < frame.registers.len())?;
            }
            sure(scheduler.join_waiters.insert(target, waiters).is_none())?;
        }

        let mut ready = FxHashSet::default();
        for index in self.list(Self::u32)? {
            let id = TaskId::new(index, 0);
            let state = scheduler.task_state(id);
            sure(state == Some(TaskState::Ready) && ready.insert(id))?;
            scheduler.ready_queue.push_back(id);
        }
        // Every other task would never go on.
        let living = scheduler.tasks.values().filter(|task| !task.is_done());
        sure(living.count() == waiting.len() + ready.len())
    }

    fn task(&mut self) -> Result<Task> {
        let id = TaskId::new(self.u32()?, 0);
        let parent_id = self.option(|from| Ok(TaskId::new(from.u32()?, 0)))?;
        let state = match self.u8()? {
            0 => TaskState::Ready,
            1 => TaskState::Suspended,
            2 => TaskState::Completed,
            3 => TaskState::Cancelled,
            _ => return Err(RestoreError::Damaged),
        };
        let mut task = Task::new(id, CallFrame::new(0, 0, 0));
        task.parent_id = parent_id;
        task.state = state;
        task.call_stack.clear();
        if task.is_done() {
            task.cancelled = self.bool()?;
            task.return_value = self.option(Self::value)?;
            task.crash_info = self.option(Self::crash)?;
            return Ok(task);
        }
        task.atomic_depth = self.u32()?;
        task.instructions_executed = self.u64()?;
        // Close to its end, this number could run over.
        sure(task.instructions_executed < u64::MAX / 2)?;
        task.is_finalizer = self.bool()?;
        task.forgotten = self.bool()?;
        sure(!task.forgotten || (task.parent_id.is_none() && !task.is_finalizer))?;
        task.finalizes = self.option(Self::entity)?;
        task.questions.failed = self.option(Self::text)?;
        task.questions.answered = self.list(|from| Ok((from.request(id)?, from.answer()?)))?;
        if !task.questions.answered.is_empty() {
            task.questions.run = task.instructions_executed + 1;
        }
        task.call_stack = self.list(Self::frame)?;
        sure(!task.call_stack.is_empty())?;
        // Nothing stops a task inside of an atomic section, so it has to be one.
        if task.atomic_depth > 0 {
            let begins = |frame: &CallFrame| {
                let module = &self.modules[frame.module_idx.unwrap_or(self.root)];
                let body = module.decoded_bodies[frame.method_idx].iter();
                let begins = body.filter(|one| matches!(one, Instruction::AtomicBegin));
                begins.count()
            };
            let begins: usize = task.call_stack.iter().map(begins).sum();
            sure(task.atomic_depth as usize <= begins)?;
        }
        for pair in task.call_stack.windows(2) {
            let register = pair[1].return_register;
            let is_there = (register as usize) < pair[0].registers.len();
            sure(is_there || register == INITIAL_VALUE_SINK)?;
        }
        Ok(task)
    }

    fn frame(&mut self) -> Result<CallFrame> {
        let (module_idx, method_idx) = self.method()?;
        let loaded = &self.modules[module_idx];
        // A call that never returns can be the last instruction.
        let length = loaded.decoded_bodies[method_idx].len();
        let pc = self.index_below(length + 1)?;
        let return_register = self.u16()?;
        let mut frame = CallFrame::new_in_module(module_idx, method_idx, 0, return_register);
        frame.pc = pc;
        frame.registers = self.values()?;
        let body = loaded.module.method_bodies.get(method_idx);
        let body = body.ok_or(RestoreError::Damaged)?;
        sure(frame.registers.len() == body.register_types.len())?;
        // A handler never runs in the middle, where it could be part of a loop.
        let body = loaded.decoded_bodies[method_idx].iter();
        let handlers = body.filter_map(|instruction| match instruction {
            Instruction::DeferPush { method_idx, .. } => Some(*method_idx as usize),
            _ => None,
        });
        frame.defer_stack = self.list(Self::index)?;
        if !frame.defer_stack.is_empty() {
            let handlers: FxHashSet<_> = handlers.collect();
            sure(frame.defer_stack.iter().all(|pc| handlers.contains(pc)))?;
        }
        frame.initial = self.values()?;
        sure(!changes_entity(&frame, self.root, self.modules))?;
        Ok(frame)
    }

    fn crash(&mut self) -> Result<CrashInfo> {
        Ok(CrashInfo {
            message: self.text()?,
            stack_trace: self.list(|from| {
                let (module_idx, method_idx) = from.method()?;
                let module = &from.modules[module_idx].module;
                let name = module.method_defs.get(method_idx).map(|method| method.name);
                let name = name.and_then(|name| read_string(&module.string_heap, name).ok());
                Ok(StackFrame {
                    module_idx,
                    method_idx,
                    method_name: name.unwrap_or_default().to_string(),
                    pc: from.index()?,
                    line: from.u32()?,
                    column: from.u32()?,
                    registers: vec![],
                })
            })?,
        })
    }

    // ── What an instruction has asked ──────────────────────────

    fn request(&mut self, task_id: TaskId) -> Result<HostRequest> {
        Ok(match self.u8()? {
            0 => HostRequest::Choice {
                task_id,
                kind: self.shown(0)?,
                options: self.list(|from| from.shown(0))?,
            },
            1 => HostRequest::EntitySpawn {
                task_id,
                entity_type: self.entity_type(0)?,
                fields: self.values()?,
                components: self.list(|from| {
                    Ok(ComponentValues {
                        component: from.component()?,
                        fields: from.list(|from| Ok((from.index()?, from.value()?)))?,
                    })
                })?,
            },
            2 => HostRequest::FindEntities {
                task_id,
                entity_type: self.option(|from| from.entity_type(0))?,
            },
            3 => HostRequest::EntityAlive {
                task_id,
                entity: self.entity()?,
            },
            4 => HostRequest::EntityTypeOf {
                task_id: Some(task_id),
                entity: self.entity()?,
            },
            5 => HostRequest::FieldRead {
                task_id,
                entity: self.entity()?,
                component: self.component()?,
                field: self.index()?,
            },
            6 => HostRequest::FieldWrite {
                task_id,
                entity: self.entity()?,
                component: self.component()?,
                field: self.index()?,
                value: self.value()?,
            },
            7 => HostRequest::GetComponent {
                task_id,
                entity: self.entity()?,
                component: self.component()?,
                optional: self.bool()?,
            },
            _ => return Err(RestoreError::Damaged),
        })
    }

    fn answer(&mut self) -> Result<HostResponse> {
        Ok(match self.u8()? {
            0 => HostResponse::Value(self.value()?),
            1 => HostResponse::EntityHandle(self.entity()?),
            2 => HostResponse::Entities(self.list(Self::entity)?),
            3 => HostResponse::EntityType(self.option(|from| {
                // The instruction checks what the host says about it.
                let (module_idx, type_def_idx) = from.type_def()?;
                let args = from.list(|from| from.full_type(0))?;
                Ok(EntityType::new(module_idx, type_def_idx).with_args(args))
            })?),
            4 => HostResponse::Confirmed,
            5 => HostResponse::Error(HostError::NotSupported(self.text()?)),
            6 => HostResponse::Error(HostError::Failed(self.text()?)),
            7 => HostResponse::Suspend,
            _ => return Err(RestoreError::Damaged),
        })
    }

    fn shown(&mut self, depth: usize) -> Result<Shown> {
        Ok(Shown {
            type_name: self.text()?,
            type_args: self.option(|from| from.list(Self::text))?,
            fields: self.list(|from| Ok((from.text()?, from.shown_value(depth)?)))?,
        })
    }

    fn shown_value(&mut self, depth: usize) -> Result<ShownValue> {
        sure(depth < MAX_DEPTH)?;
        let depth = depth + 1;
        Ok(match self.u8()? {
            0 => ShownValue::Null,
            1 => ShownValue::Int(self.u64()? as i64),
            2 => ShownValue::Float(f64::from_bits(self.u64()?)),
            3 => ShownValue::Bool(false),
            4 => ShownValue::Bool(true),
            5 => ShownValue::String(self.text()?),
            6 => ShownValue::Entity(self.entity()?),
            7 => ShownValue::Object(self.shown(depth)?),
            8 => ShownValue::Variant {
                type_name: self.text()?,
                variant: self.u16()?,
                name: self.text()?,
                values: self.list(|from| from.shown_value(depth))?,
            },
            9 => ShownValue::Array(self.list(|from| from.shown_value(depth))?),
            10 => ShownValue::Opaque,
            _ => return Err(RestoreError::Damaged),
        })
    }
}

/// Every struct value names a struct, and no struct contains itself. The runtime copies a
/// struct with those in its `mut` fields, which would never end.
fn check_structs(objects: &[HeapObject], modules: &[LoadedModule]) -> Result<()> {
    let structs = |values: &[Value]| {
        values.iter().all(|value| match value {
            Value::Struct { href, .. } => {
                matches!(objects[href.0 as usize], HeapObject::Struct { .. })
            }
            _ => true,
        })
    };
    sure(objects.iter().all(|object| structs(object.values())))?;

    let copied = |at: usize| {
        let HeapObject::Struct {
            type_key, fields, ..
        } = &objects[at]
        else {
            return Some(vec![]);
        };
        let module = modules.get((type_key >> 16) as usize);
        let places = module.and_then(|one| one.mutable_fields.get((type_key & 0xffff) as usize));
        let values = places.into_iter().flatten().map(|&at| fields.get(at));
        // A missing field makes the whole result `None`.
        let values: Option<Vec<_>> = values.collect();
        let inner = values?.into_iter().filter_map(|value| match value {
            Value::Struct { href, .. } => Some(href.0 as usize),
            _ => None,
        });
        Some(inner.collect::<Vec<_>>())
    };
    #[derive(Clone, Copy, PartialEq)]
    enum Found {
        New,
        Open,
        Done { copies: u32, depth: u32 },
    }
    let mut found = vec![Found::New; objects.len()];
    let mut stack = vec![];
    for start in 0..objects.len() {
        stack.push(start);
        while let Some(&at) = stack.last() {
            if let Found::Done { .. } = found[at] {
                stack.pop();
                continue;
            }
            let inner = copied(at).ok_or(RestoreError::Damaged)?;
            if found[at] == Found::New {
                found[at] = Found::Open;
                sure(inner.iter().all(|&one| found[one] != Found::Open))?;
                stack.extend(inner.iter().filter(|&&one| found[one] == Found::New));
                continue;
            }
            let (mut copies, mut depth) = (1_u32, 1_u32);
            for one in inner {
                if let Found::Done {
                    copies: c,
                    depth: d,
                } = found[one]
                {
                    copies = copies.saturating_add(c);
                    depth = depth.max(d + 1);
                }
            }
            sure(copies <= MAX_COPIES && depth <= MAX_COPY_DEPTH)?;
            found[at] = Found::Done { copies, depth };
            stack.pop();
        }
    }
    Ok(())
}
