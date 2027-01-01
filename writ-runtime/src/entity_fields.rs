//! The script fields of an entity as plain values, so that they can live longer than one
//! run of a script (spec 2.14.4).
//!
//! Types, fields and variants go by their names, not by their numbers in a module. So the
//! values also fit after the script was changed, as long as the fields are the same.

use rustc_hash::FxHashSet;
use thiserror::Error;
use writ_module::heap::{read_blob, read_string};
use writ_module::instruction::ArrayDefaultKind;
use writ_module::signature::decode_type_signature;
use writ_module::tables::TableId;
use writ_module::{MetadataToken, TypeDefKind};

use crate::entity::{EntitySlot, EntityState, EntityType};
use crate::full_type::FullType;
use crate::gc::GcHeap;
use crate::heap::HeapObject;
use crate::host::RuntimeHost;
use crate::loader::LoadedModule;
use crate::reach::Reached;
use crate::runtime::Runtime;
use crate::shown::{SHOWN_DEPTH, Shown, ShownValue};
use crate::task::Task;
use crate::type_specs::{NominalSpace, is_any_entity, is_entity_type, is_full};
use crate::value::{EntityId, HeapRef, TaskId, Value};

/// How many bytes the fields of one entity can have, and for how many each value counts:
/// at most 262,144 values. A struct that is in many others is there once for each of them,
/// so a few objects could fill the memory.
const MOST: usize = 1 << 26;
const VALUE: usize = 1 << 8;

/// Why the script fields of an entity cannot be read or given. A `field` is the way to the
/// value, such as `bag.items[3].name`.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum FieldsError {
    #[error("the program has no such entity type")]
    NoSuchType,
    /// The runtime knows the entity already, with another type.
    #[error("the entity has another type")]
    OtherType,
    /// The entity is being made or destroyed, or it is destroyed.
    #[error("the entity is being made or destroyed")]
    EntityChanges,
    /// The type has a field for which no value is given.
    #[error("there is no value for the field `{field}`")]
    Missing { field: String },
    /// There is a value for a field that the type does not have, or a second one.
    #[error("the type has no field `{field}`, or it is given twice")]
    Unknown { field: String },
    /// The value does not fit to the type of the field.
    #[error("the field `{field}` needs a value of the type `{needed}`")]
    WrongType { field: String, needed: String },
    /// The value makes sense only in the run that has it.
    #[error("the field `{field}` cannot be kept: {reason}")]
    NotKept { field: String, reason: String },
}

type Result<T> = std::result::Result<T, FieldsError>;

impl<H: RuntimeHost> Runtime<H> {
    /// The script fields of an entity by their names, to give them to `set_entity_fields`
    /// of a later run. Nothing changes.
    ///
    /// `None` if the runtime has no fields of it: its type has none, or no script has used
    /// them, so that they would still start with their defaults.
    ///
    /// Numbers, texts, entities, arrays, structs, classes and enums can be read. These are
    /// an error: functions, values whose type is a contract, what `typeof` gives, an
    /// option in an option, and an array or an object of a class that is in the fields
    /// twice or in itself, since it would become two. An object of a class that something
    /// else has as well becomes an object of its own.
    pub fn entity_fields(&self, entity: EntityId) -> Result<Option<Vec<(String, ShownValue)>>> {
        let Some(slot) = self.scheduler.entity_registry.entities.get(&entity) else {
            return Ok(None);
        };
        if slot.state != EntityState::Alive {
            return Err(FieldsError::EntityChanges);
        }
        let (Some(entity_type), Some(fields)) = (&slot.entity_type, slot.fields) else {
            return Ok(None);
        };
        let mut reader = Reader {
            heap: self.heap.as_ref(),
            around: Around::new(&self.domain.modules),
            met: FxHashSet::default(),
            left: MOST,
        };
        let Ok(HeapObject::Struct { fields, .. }) = reader.heap.get_object(fields) else {
            return Ok(None);
        };
        let declared = fields_of(entity_type, reader.around.modules);
        reader.fields(declared, fields).map(Some)
    }

    /// Give an entity the script fields that it had at the end of an earlier run.
    ///
    /// All fields have to be there, with the names and types that they have in the program
    /// that is loaded now. Otherwise it is an error, and nothing has changed. The host is
    /// asked for nothing, and no default and no hook runs.
    ///
    /// Do it before a script uses the entity. Fields that the runtime has already are
    /// replaced, also those that the start values of globals have used. An entity whose
    /// type has a field without a default can only be used once it has them.
    ///
    /// Whether an entity in a value has the type of its field is for the host to know.
    pub fn set_entity_fields(
        &mut self,
        entity: EntityId,
        entity_type: &EntityType,
        fields: &[(String, ShownValue)],
    ) -> Result<()> {
        let modules = &self.domain.modules;
        if !is_entity_type(entity_type, modules)
            || is_any_entity(entity_type, modules)
            || !is_full(entity_type, modules)
        {
            return Err(FieldsError::NoSuchType);
        }
        let slot = self.scheduler.entity_registry.entities.get(&entity);
        if let Some(slot) = slot {
            if slot.state != EntityState::Alive {
                return Err(FieldsError::EntityChanges);
            }
            if slot.entity_type.as_ref() != Some(entity_type) {
                return Err(FieldsError::OtherType);
            }
        }
        let there = slot.and_then(|slot| slot.fields);
        let mut maker = Maker {
            heap: self.heap.as_mut(),
            around: Around::new(modules),
            finalizable: vec![],
        };
        let values = maker.fields(fields_of(entity_type, modules), fields)?;
        // Not before all is right: what nobody gets must not run an `on finalize`.
        for object in maker.finalizable {
            self.heap.mark_finalizable(object);
        }
        if values.is_empty() {
            return Ok(());
        }
        if let Some(there) = there
            && let Ok(HeapObject::Struct { fields, .. }) = self.heap.get_object_mut(there)
        {
            *fields = values;
            return Ok(());
        }
        let fields = self.heap.alloc_struct_initialized(u32::MAX, None, values);
        let registry = &mut self.scheduler.entity_registry;
        registry.adopt(entity, entity_type.clone(), fields);
        Ok(())
    }
}

/// Why the entities cannot be forgotten now.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum ForgetError {
    /// The task is not done. It could find an entity again, whose script fields would then
    /// have their defaults.
    #[error("task {} is not done", .0.index)]
    TaskRuns(TaskId),
    /// An entity is being made or destroyed, or its `on finalize` did not run yet.
    #[error("an entity is being made or destroyed, or waits for its `on finalize`")]
    EntityChanges,
    /// The host gave back an object that it has kept without `RuntimeHost::held_values`. So
    /// nobody knows which entities are in it.
    #[error("a value names an object that is gone")]
    LostObject,
}

impl<H: RuntimeHost> Runtime<H> {
    /// Forget the types and script fields of all entities that nothing holds any more, so
    /// that the same runtime can be used for the next run.
    ///
    /// Read `entity_fields` and call `forget_task` before. The entities live on for the
    /// host, which is asked for nothing, and no hook runs. When a script meets a forgotten
    /// one again, it is like the first time: the host says its type, and the fields start
    /// with their defaults or with those of `set_entity_fields`.
    ///
    /// Gives the handles that something still holds, in their order: a global, an object
    /// that one of them leads to or that waits for its `on finalize`, the result of a task
    /// that is not forgotten, `RuntimeHost::held_values`, or a script field of an entity
    /// that is held itself. Nothing changes for these entities. The runtime can name them
    /// to the host at any time, so **none of these handles may be given to another entity**
    /// (spec 2.14.4). If the list is empty, the runtime has no handle at all.
    ///
    /// After an error nothing has changed.
    pub fn forget_entities(&mut self) -> std::result::Result<Vec<EntityId>, ForgetError> {
        let scheduler = &self.scheduler;
        let running = scheduler.tasks.values().filter(|task| !task.is_done());
        if let Some(task) = running.map(|task| task.id).min_by_key(|id| id.index) {
            return Err(ForgetError::TaskRuns(task));
        }
        let registry = &scheduler.entity_registry;
        // The one whose `on finalize` is done is only there until the next collection.
        let is_over = |slot: &EntitySlot| {
            let task = slot.finalizer.map(|task| scheduler.tasks.get(&task));
            task.is_some_and(|task| task.is_none_or(Task::is_done))
        };
        let mut slots = registry.entities.values();
        if slots.any(|slot| slot.state != EntityState::Alive && !is_over(slot)) {
            return Err(ForgetError::EntityChanges);
        }

        let mut held = Reached::from(scheduler);
        let values = self.host.held_values();
        values.iter().for_each(|value| held.value(value));
        let waiting = self.heap.finalizable();
        waiting.into_iter().for_each(|object| held.object(object));
        let fields_of = |entity| {
            let slot = registry.entities.get(&entity);
            slot.filter(|slot| !is_over(slot))?.fields
        };
        let followed = held.follow(self.heap.as_ref(), fields_of);
        followed.map_err(|_| ForgetError::LostObject)?;

        let held = held.entities;
        let entities = &mut self.scheduler.entity_registry.entities;
        entities.retain(|entity, slot| slot.state == EntityState::Alive && held.contains(entity));
        let mut held: Vec<_> = held.into_iter().collect();
        held.sort_by_key(|entity| (entity.index, entity.generation));
        Ok(held)
    }
}

/// The name and the type of each field. `None` for a type that the runtime does not know.
type Declared = Vec<(String, Option<FullType>)>;

fn fields_of(owner: &EntityType, modules: &[LoadedModule]) -> Declared {
    let range = modules[owner.module_idx]
        .module
        .type_field_range(owner.type_def_idx);
    declared(owner.module_idx, range, &owner.args, modules)
}

fn declared(
    module_idx: usize,
    range: std::ops::Range<usize>,
    args: &[FullType],
    modules: &[LoadedModule],
) -> Declared {
    let module = &modules[module_idx].module;
    let fields = module.field_defs.get(range).unwrap_or_default();
    let of_field = |field: &writ_module::tables::FieldDefRow| {
        let name = read_string(&module.string_heap, field.name).unwrap_or("?");
        let signature = read_blob(&module.blob_heap, field.type_sig).ok();
        let signature = signature.and_then(|blob| decode_type_signature(blob).ok());
        let full = signature.and_then(|signature| {
            FullType::of_signature(&signature, module_idx, NominalSpace::Any, modules)
        });
        (
            name.to_string(),
            full.and_then(|full| with_args(&full, args)),
        )
    };
    fields.iter().map(of_field).collect()
}

/// The type with these types for its type parameters.
fn with_args(full: &FullType, given: &[FullType]) -> Option<FullType> {
    let all = |types: &[FullType]| -> Option<Vec<FullType>> {
        types.iter().map(|one| with_args(one, given)).collect()
    };
    Some(match full {
        FullType::Parameter(number) => given.get(usize::from(*number))?.clone(),
        FullType::Array(element) => FullType::Array(Box::new(with_args(element, given)?)),
        FullType::Named {
            module_idx,
            type_def_idx,
            args,
        } => FullType::Named {
            module_idx: *module_idx,
            type_def_idx: *type_def_idx,
            args: all(args)?,
        },
        other => other.clone(),
    })
}

/// What a value of a type consists of.
enum Shape {
    Int,
    Float,
    Bool,
    String,
    Entity,
    Option(FullType),
    Array(FullType),
    /// A struct or a class.
    Object {
        module_idx: usize,
        type_def_idx: usize,
        is_class: bool,
        fields: Declared,
    },
    /// The name of each variant, and its values.
    Enum {
        type_key: u32,
        variants: Vec<(String, Declared)>,
    },
}

/// Where reading or making is now.
struct Around<'a> {
    modules: &'a [LoadedModule],
    path: Vec<String>,
}

impl<'a> Around<'a> {
    fn new(modules: &'a [LoadedModule]) -> Self {
        let path = vec![];
        Self { modules, path }
    }

    fn field(&self) -> String {
        let path = self.path.concat();
        path.strip_prefix('.').unwrap_or(&path).to_string()
    }

    fn not_kept<T>(&self, reason: &str) -> Result<T> {
        Err(FieldsError::NotKept {
            field: self.field(),
            reason: reason.into(),
        })
    }

    fn name(&self, full: &FullType) -> String {
        crate::type_names::type_name(full, self.modules).unwrap_or_else(|| "?".into())
    }

    fn wrong_type<T>(&self, needed: &FullType) -> Result<T> {
        Err(FieldsError::WrongType {
            field: self.field(),
            needed: self.name(needed),
        })
    }

    /// What a value of this type consists of, or why it cannot outlive a run.
    fn shape(&self, full: Option<&FullType>) -> Result<Shape> {
        if self.path.len() > SHOWN_DEPTH {
            return self.not_kept("it is nested too deep");
        }
        let (module_idx, type_def_idx, args) = match full {
            Some(FullType::Int) => return Ok(Shape::Int),
            Some(FullType::Float) => return Ok(Shape::Float),
            Some(FullType::Bool) => return Ok(Shape::Bool),
            Some(FullType::String) => return Ok(Shape::String),
            Some(FullType::Entity) => return Ok(Shape::Entity),
            Some(FullType::Array(element)) => return Ok(Shape::Array((**element).clone())),
            Some(FullType::Function { .. }) => return self.not_kept("it is a function"),
            Some(FullType::Contract { .. }) => {
                return self.not_kept("its type is a contract, so it can be anything");
            }
            Some(FullType::Named {
                module_idx,
                type_def_idx,
                args,
            }) => (*module_idx, *type_def_idx, args),
            Some(FullType::Void | FullType::Parameter(_)) | None => {
                return self.not_kept("its type is only for a running script");
            }
        };
        let module = &self.modules[module_idx].module;
        let own = || {
            let range = module.type_field_range(type_def_idx);
            declared(module_idx, range, args, self.modules)
        };
        let is_option = |module_idx: usize, type_def_idx: usize| {
            crate::shown::type_name(self.modules, module_idx, type_def_idx).as_deref()
                == Some("writ::Option")
        };
        match TypeDefKind::from_u8(module.type_defs[type_def_idx].kind) {
            Some(TypeDefKind::Entity) => Ok(Shape::Entity),
            Some(TypeDefKind::Enum) if is_option(module_idx, type_def_idx) => match &args[..] {
                [
                    FullType::Named {
                        module_idx,
                        type_def_idx,
                        ..
                    },
                ] if is_option(*module_idx, *type_def_idx) => {
                    self.not_kept("it is an option in an option")
                }
                [inner] => Ok(Shape::Option(inner.clone())),
                _ => self.not_kept("its type is only for a running script"),
            },
            Some(TypeDefKind::Enum) => {
                let variants = module.type_variants(type_def_idx).into_iter();
                let variants = variants.map(|(variant, range)| {
                    let name = read_string(&module.string_heap, variant.name).unwrap_or("?");
                    let values = declared(module_idx, range, args, self.modules);
                    (name.to_string(), values)
                });
                Ok(Shape::Enum {
                    type_key: type_key(module_idx, type_def_idx),
                    variants: variants.collect(),
                })
            }
            // `typeof` gives the same object each time, and the runtime knows it.
            Some(TypeDefKind::Class) if module_idx == 0 => {
                self.not_kept("its type is only for a running script")
            }
            Some(kind @ (TypeDefKind::Struct | TypeDefKind::Class)) => Ok(Shape::Object {
                module_idx,
                type_def_idx,
                is_class: kind == TypeDefKind::Class,
                fields: own(),
            }),
            Some(TypeDefKind::Component) | None => self.not_kept("the host has its values"),
        }
    }
}

fn type_key(module_idx: usize, type_def_idx: usize) -> u32 {
    ((module_idx as u32) << 16) | type_def_idx as u32
}

struct Reader<'a> {
    heap: &'a dyn GcHeap,
    around: Around<'a>,
    /// The arrays and objects of classes so far. They can change, so that it matters
    /// whether two places have the same one.
    met: FxHashSet<HeapRef>,
    left: usize,
}

impl Reader<'_> {
    fn fields(
        &mut self,
        declared: Declared,
        values: &[Value],
    ) -> Result<Vec<(String, ShownValue)>> {
        let mut shown = Vec::with_capacity(declared.len());
        for (at, (name, full)) in declared.into_iter().enumerate() {
            self.around.path.push(format!(".{name}"));
            let value = values.get(at).copied().unwrap_or_default();
            let value = self.value(full.as_ref(), value)?;
            self.around.path.pop();
            shown.push((name, value));
        }
        Ok(shown)
    }

    fn pay(&mut self, size: usize) -> Result<()> {
        match self.left.checked_sub(size) {
            Some(left) => self.left = left,
            None => return self.around.not_kept("the fields are too large"),
        }
        Ok(())
    }

    fn meet(&mut self, object: HeapRef) -> Result<()> {
        if !self.met.insert(object) {
            let reason = "the same array or object is in the fields twice, or in itself";
            return self.around.not_kept(reason);
        }
        Ok(())
    }

    fn value(&mut self, full: Option<&FullType>, value: Value) -> Result<ShownValue> {
        let shape = self.around.shape(full)?;
        self.pay(VALUE)?;
        let (object, inner) = match value {
            Value::Ref(object) | Value::Struct { href: object, .. } => {
                (Some(object), self.heap.get_object(object).ok())
            }
            _ => (None, None),
        };
        if let Some(HeapObject::Boxed(inner)) = inner {
            self.around.path.push(String::new());
            let value = self.value(full, *inner);
            self.around.path.pop();
            return value;
        }
        Ok(match (shape, value, inner) {
            (Shape::Int, Value::Int(number), _) => ShownValue::Int(number),
            (Shape::Float, Value::Float(number), _) => ShownValue::Float(number),
            (Shape::Bool, Value::Bool(truth), _) => ShownValue::Bool(truth),
            (Shape::Entity, Value::Entity(entity), _) => ShownValue::Entity(entity),
            (Shape::String, _, Some(HeapObject::String(text))) => {
                self.pay(text.len())?;
                ShownValue::String(text.clone())
            }
            (Shape::Option(_), Value::Void, _) => ShownValue::Null,
            (Shape::Option(inner), _, Some(HeapObject::Enum { fields, .. })) => match fields[..] {
                [] => ShownValue::Null,
                [some, ..] => self.value(Some(&inner), some)?,
            },
            (Shape::Array(element), _, Some(HeapObject::Array { elements, .. })) => {
                self.meet(object.expect("an array is an object"))?;
                let mut shown = Vec::with_capacity(elements.len());
                for (at, value) in elements.iter().enumerate() {
                    self.around.path.push(format!("[{at}]"));
                    shown.push(self.value(Some(&element), *value)?);
                    self.around.path.pop();
                }
                ShownValue::Array(shown)
            }
            (
                Shape::Object {
                    module_idx,
                    type_def_idx,
                    is_class,
                    fields: declared,
                },
                _,
                Some(HeapObject::Struct {
                    type_key: key,
                    fields,
                    ..
                }),
            ) if *key == type_key(module_idx, type_def_idx) => {
                if is_class {
                    self.meet(object.expect("a struct is an object"))?;
                }
                let args = match full {
                    Some(FullType::Named { args, .. }) => &args[..],
                    _ => &[],
                };
                let args = args.iter().map(|arg| self.around.name(arg)).collect();
                let modules = self.around.modules;
                let name = crate::shown::type_name(modules, module_idx, type_def_idx);
                ShownValue::Object(Shown {
                    type_name: name.unwrap_or_else(|| "?".into()),
                    type_args: Some(args),
                    fields: self.fields(declared, fields)?,
                })
            }
            (
                Shape::Enum {
                    type_key: key,
                    variants,
                },
                _,
                Some(HeapObject::Enum {
                    type_idx,
                    tag,
                    fields,
                }),
            ) if *type_idx == key && usize::from(*tag) < variants.len() => {
                let (name, declared) = variants.into_iter().nth(usize::from(*tag)).expect("it is");
                let values = self.fields(declared, fields)?;
                let modules = self.around.modules;
                let owner = ((key >> 16) as usize, (key & 0xffff) as usize);
                let type_name = crate::shown::type_name(modules, owner.0, owner.1);
                ShownValue::Variant {
                    type_name: type_name.unwrap_or_else(|| "?".into()),
                    variant: *tag,
                    name,
                    values: values.into_iter().map(|(_, value)| value).collect(),
                }
            }
            _ => return self.around.not_kept("it has no value of its type"),
        })
    }
}

struct Maker<'a> {
    heap: &'a mut dyn GcHeap,
    around: Around<'a>,
    /// The new objects whose class has an `on finalize`.
    finalizable: Vec<HeapRef>,
}

impl Maker<'_> {
    fn fields(&mut self, declared: Declared, given: &[(String, ShownValue)]) -> Result<Vec<Value>> {
        let mut known = FxHashSet::default();
        for (name, _) in given {
            let is_declared = declared.iter().any(|(one, _)| one == name);
            if !is_declared || !known.insert(name.as_str()) {
                self.around.path.push(format!(".{name}"));
                let field = self.around.field();
                return Err(FieldsError::Unknown { field });
            }
        }
        let mut values = Vec::with_capacity(declared.len());
        for (name, full) in &declared {
            self.around.path.push(format!(".{name}"));
            let Some((_, value)) = given.iter().find(|(one, _)| one == name) else {
                let field = self.around.field();
                return Err(FieldsError::Missing { field });
            };
            values.push(self.value(full.as_ref(), value)?);
            self.around.path.pop();
        }
        Ok(values)
    }

    fn value(&mut self, full: Option<&FullType>, given: &ShownValue) -> Result<Value> {
        let shape = self.around.shape(full)?;
        let full = full.expect("a type with a shape");
        Ok(match (shape, given) {
            (Shape::Int, ShownValue::Int(number)) => Value::Int(*number),
            (Shape::Float, ShownValue::Float(number)) => Value::Float(*number),
            (Shape::Bool, ShownValue::Bool(truth)) => Value::Bool(*truth),
            (Shape::Entity, ShownValue::Entity(entity)) => Value::Entity(*entity),
            (Shape::String, ShownValue::String(text)) => Value::Ref(self.heap.alloc_string(text)),
            (Shape::Option(_), ShownValue::Null) => Value::Void,
            (Shape::Option(inner), some) => {
                let some = self.value(Some(&inner), some)?;
                Value::Ref(crate::dispatch::alloc_some(self.heap, some))
            }
            (Shape::Array(element), ShownValue::Array(given)) => {
                let mut values = Vec::with_capacity(given.len());
                for (at, value) in given.iter().enumerate() {
                    self.around.path.push(format!("[{at}]"));
                    values.push(self.value(Some(&element), value)?);
                    self.around.path.pop();
                }
                let array = self.heap.alloc_array(self.default_kind(&element).operand());
                if let Ok(HeapObject::Array { elements, .. }) = self.heap.get_object_mut(array) {
                    *elements = values;
                }
                Value::Ref(array)
            }
            (
                Shape::Object {
                    module_idx,
                    type_def_idx,
                    is_class,
                    fields,
                },
                ShownValue::Object(given),
            ) => {
                let modules = self.around.modules;
                let name = crate::shown::type_name(modules, module_idx, type_def_idx);
                if name.as_ref() != Some(&given.type_name) {
                    return self.around.wrong_type(full);
                }
                let type_spec = self.type_spec(full)?;
                let fields = self.fields(fields, &given.fields)?;
                let key = type_key(module_idx, type_def_idx);
                let object = self.heap.alloc_struct_initialized(key, type_spec, fields);
                if is_class {
                    let hooks = &modules[module_idx].finalize_hooks;
                    if hooks[type_def_idx].is_some() {
                        self.finalizable.push(object);
                    }
                    Value::Ref(object)
                } else {
                    let row = (type_def_idx + 1) as u32;
                    Value::Struct {
                        type_idx: MetadataToken::new(TableId::TypeDef.as_u8(), row).0,
                        href: object,
                    }
                }
            }
            (
                Shape::Enum { type_key, variants },
                ShownValue::Variant {
                    type_name,
                    name,
                    values: given,
                    ..
                },
            ) => {
                let owner = ((type_key >> 16) as usize, (type_key & 0xffff) as usize);
                let needed = crate::shown::type_name(self.around.modules, owner.0, owner.1);
                // The name counts, since a new variant changes the numbers.
                let tag = variants.iter().position(|(one, _)| one == name);
                let Some(tag) = tag.filter(|_| needed.as_ref() == Some(type_name)) else {
                    return self.around.wrong_type(full);
                };
                let declared = &variants[tag].1;
                if declared.len() != given.len() {
                    return self.around.wrong_type(full);
                }
                let mut values = Vec::with_capacity(given.len());
                for ((name, full), value) in declared.iter().zip(given) {
                    self.around.path.push(format!(".{name}"));
                    values.push(self.value(full.as_ref(), value)?);
                    self.around.path.pop();
                }
                Value::Ref(self.heap.alloc_enum(type_key, tag as u16, values))
            }
            _ => return self.around.wrong_type(full),
        })
    }

    /// With what an array of this type grows, as the compiler says it.
    fn default_kind(&self, element: &FullType) -> ArrayDefaultKind {
        match element {
            FullType::Int => ArrayDefaultKind::Int,
            FullType::Float => ArrayDefaultKind::Float,
            FullType::Bool => ArrayDefaultKind::Bool,
            FullType::String => ArrayDefaultKind::String,
            FullType::Named {
                module_idx,
                type_def_idx,
                ..
            } => {
                let module = &self.around.modules[*module_idx].module;
                match TypeDefKind::from_u8(module.type_defs[*type_def_idx].kind) {
                    Some(TypeDefKind::Struct) | None => ArrayDefaultKind::Unavailable,
                    _ => ArrayDefaultKind::NullReference,
                }
            }
            _ => ArrayDefaultKind::NullReference,
        }
    }

    /// An object of a type with type arguments names them by a row of a module.
    fn type_spec(&self, full: &FullType) -> Result<Option<(usize, u32)>> {
        if !matches!(full, FullType::Named { args, .. } if !args.is_empty()) {
            return Ok(None);
        }
        let modules = self.around.modules;
        for (module_idx, loaded) in modules.iter().enumerate() {
            for row in 1..=loaded.module.type_specs.len() {
                let token = MetadataToken::new(TableId::TypeSpec.as_u8(), row as u32);
                let found = FullType::of_token(token, module_idx, NominalSpace::Type, modules);
                if found.as_ref() == Some(full) {
                    return Ok(Some((module_idx, token.0)));
                }
            }
        }
        self.around
            .not_kept("the program makes no object of its type")
    }
}
