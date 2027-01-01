//! What the runtime knows about entities.
//!
//! The entities belong to the host. The runtime keeps their script fields, and in which
//! part of its life an entity is while a script makes or destroys it. Everything else it
//! asks the host.

use rustc_hash::FxHashMap;

use crate::error::RuntimeError;
use crate::full_type::FullType;
use crate::value::{EntityId, HeapRef, TaskId, Value};

/// Where in its life an entity is that the runtime keeps something about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntityState {
    /// The host made it, but it is not complete: between SPAWN_ENTITY and INIT_ENTITY.
    Pending,
    Alive,
    /// Its `on destroy` runs, or the host is about to destroy it.
    Destroying,
    /// It is gone. Its script fields wait for `on finalize`, and only this hook sees them.
    Destroyed,
}

/// An entity type of a loaded program: which module declares it, and which of the types
/// of this module it is.
///
/// `Domain::entity_type_name` and `Domain::find_entity_type` translate it, since the
/// numbers are only good for the program that is loaded now. The type arguments belong to
/// the type: `Spawner<Wolf>` and `Spawner<Deer>` are different ones.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct EntityType {
    pub module_idx: usize,
    pub type_def_idx: usize,
    pub args: Vec<FullType>,
}

impl EntityType {
    pub fn new(module_idx: usize, type_def_idx: usize) -> Self {
        Self {
            module_idx,
            type_def_idx,
            args: vec![],
        }
    }

    pub fn with_args(mut self, args: Vec<FullType>) -> Self {
        self.args = args;
        self
    }
}

/// A component type of a loaded program, like `EntityType` for entities.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct ComponentType {
    pub module_idx: usize,
    pub type_def_idx: usize,
}

impl ComponentType {
    pub fn new(module_idx: usize, type_def_idx: usize) -> Self {
        Self {
            module_idx,
            type_def_idx,
        }
    }

    pub(crate) fn from_key(key: u32) -> Self {
        Self::new((key >> 16) as usize, (key & 0xffff) as usize)
    }

    pub(crate) fn key(&self) -> u32 {
        ((self.module_idx as u32) << 16) | self.type_def_idx as u32
    }
}

/// With which values a component of a new entity starts.
#[derive(Debug, Clone, PartialEq)]
pub struct ComponentValues {
    pub component: ComponentType,
    /// The place of the field in the component, and its value. A field that is not here
    /// starts with a value that the host chooses.
    pub fields: Vec<(usize, Value)>,
}

/// What the runtime keeps about one entity.
#[derive(Debug)]
pub(crate) struct EntitySlot {
    pub(crate) state: EntityState,
    /// The task that makes it, as long as it is pending.
    pub(crate) maker: Option<TaskId>,
    /// `None` for an entity without a type of its own in Writ.
    pub(crate) entity_type: Option<EntityType>,
    /// The script fields. `None` if the type has none.
    pub(crate) fields: Option<HeapRef>,
    /// Whether the type has an `on finalize`, which follows the end.
    pub(crate) finalizes: bool,
    /// The task that runs `on finalize`.
    pub(crate) finalizer: Option<TaskId>,
}

/// The script fields of entities by the handles of the host.
///
/// An entity without script fields is only here while a script makes or destroys it.
#[derive(Debug, Default)]
pub struct EntityRegistry {
    pub(crate) entities: FxHashMap<EntityId, EntitySlot>,
    /// The types of which a task looks for the one entity, or makes it, and the tasks that
    /// want the same meanwhile. There would be two if they did not wait.
    singletons: FxHashMap<EntityType, (TaskId, Vec<TaskId>)>,
    /// The tasks that have waited long enough.
    pub(crate) awake: Vec<TaskId>,
    /// The entity whose `on finalize` runs right now.
    pub(crate) finalizing: Option<EntityId>,
}

impl EntityRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Let a task find or make the one entity of a type. `false` if another one does so:
    /// then the task has to wait until it is in `awake`.
    pub(crate) fn begin_singleton(&mut self, entity_type: &EntityType, task: TaskId) -> bool {
        let Some((owner, waiting)) = self.singletons.get_mut(entity_type) else {
            let entry = (task, vec![]);
            self.singletons.insert(entity_type.clone(), entry);
            return true;
        };
        if *owner != task {
            waiting.push(task);
        }
        *owner == task
    }

    /// The one entity of the type is there, or it cannot be made.
    pub(crate) fn end_singleton(&mut self, entity_type: &EntityType) {
        if let Some((_, waiting)) = self.singletons.remove(entity_type) {
            self.awake.extend(waiting);
        }
    }

    /// A task has crashed or is cancelled, and no other one waits for it. What it has begun
    /// to make never becomes complete.
    pub(crate) fn give_up_making(&mut self, task: TaskId) {
        self.entities.retain(|_, slot| slot.maker != Some(task));
        let awake = &mut self.awake;
        self.singletons.retain(|_, (owner, waiting)| {
            waiting.retain(|one| *one != task);
            if *owner == task {
                awake.append(waiting);
            }
            *owner != task
        });
        awake.retain(|one| *one != task);
    }

    /// Whether a task looks for the one entity of a type, or makes it.
    pub(crate) fn has_singletons(&self) -> bool {
        !self.singletons.is_empty() || !self.awake.is_empty()
    }

    /// The host made an entity for a script. It is pending until `commit_init`.
    pub(crate) fn begin_spawn(
        &mut self,
        entity: EntityId,
        entity_type: EntityType,
        fields: Option<HeapRef>,
        maker: TaskId,
    ) {
        let slot = EntitySlot {
            state: EntityState::Pending,
            maker: Some(maker),
            entity_type: Some(entity_type),
            fields,
            finalizes: false,
            finalizer: None,
        };
        self.entities.insert(entity, slot);
    }

    /// The type of an entity that a script has begun to make.
    pub(crate) fn pending_type(&self, entity: EntityId) -> Result<EntityType, RuntimeError> {
        match self.entities.get(&entity) {
            Some(EntitySlot {
                state: EntityState::Pending,
                entity_type: Some(entity_type),
                ..
            }) => Ok(entity_type.clone()),
            _ => Err(RuntimeError::ExecutionError(format!(
                "entity {}:{} is not pending",
                entity.index, entity.generation
            ))),
        }
    }

    /// A pending entity is complete and lives.
    pub(crate) fn commit_init(&mut self, entity: EntityId) {
        if let Some(slot) = self.entities.get_mut(&entity) {
            slot.state = EntityState::Alive;
            slot.maker = None;
            if slot.fields.is_none() {
                self.entities.remove(&entity);
            }
        }
    }

    /// The end of an entity begins. Its script fields stay until `end`, or until its
    /// `on finalize` is done if the type has one.
    pub(crate) fn begin_destroy(
        &mut self,
        entity: EntityId,
        entity_type: Option<EntityType>,
        finalizes: bool,
    ) {
        let slot = self.entities.entry(entity).or_insert(EntitySlot {
            state: EntityState::Destroying,
            maker: None,
            entity_type,
            fields: None,
            finalizes,
            finalizer: None,
        });
        slot.state = EntityState::Destroying;
        slot.finalizes = finalizes;
    }

    /// The entity is gone, and its script fields with it, unless they are for `on finalize`.
    pub(crate) fn end(&mut self, entity: EntityId) {
        match self.entities.get_mut(&entity) {
            Some(slot) if slot.finalizes => slot.state = EntityState::Destroyed,
            _ => {
                self.entities.remove(&entity);
            }
        }
    }

    /// The destroyed entities whose `on finalize` did not start yet.
    pub(crate) fn to_finalize(&self) -> Vec<(EntityId, EntityType)> {
        let slots = self.entities.iter();
        let mut found: Vec<_> = slots
            .filter(|(_, slot)| slot.state == EntityState::Destroyed && slot.finalizer.is_none())
            .filter_map(|(entity, slot)| Some((*entity, slot.entity_type.clone()?)))
            .collect();
        found.sort_by_key(|(entity, _)| (entity.index, entity.generation));
        found
    }

    pub(crate) fn begin_finalize(&mut self, entity: EntityId, task: TaskId) {
        if let Some(slot) = self.entities.get_mut(&entity) {
            slot.finalizer = Some(task);
        }
    }

    /// Forget the entities whose `on finalize` is done.
    pub(crate) fn drop_finalized(&mut self, is_done: impl Fn(TaskId) -> bool) {
        self.entities
            .retain(|_, slot| !slot.finalizer.is_some_and(&is_done));
    }

    /// What is known about an entity that is not gone. For its `on finalize`, it is not.
    fn slot(&self, entity: EntityId) -> Option<&EntitySlot> {
        let slot = self.entities.get(&entity)?;
        let is_there = slot.state != EntityState::Destroyed || self.finalizing == Some(entity);
        is_there.then_some(slot)
    }

    /// A script meets an entity of the host for the first time: these are its fields now.
    pub(crate) fn adopt(&mut self, entity: EntityId, entity_type: EntityType, fields: HeapRef) {
        let slot = self.entities.entry(entity).or_insert(EntitySlot {
            state: EntityState::Alive,
            maker: None,
            entity_type: Some(entity_type),
            fields: None,
            finalizes: false,
            finalizer: None,
        });
        slot.fields = Some(fields);
    }

    /// In which part of its life an entity is. `None` if the runtime keeps nothing about
    /// it: then only the host knows whether it lives.
    pub fn state(&self, entity: EntityId) -> Option<EntityState> {
        self.slot(entity).map(|slot| slot.state)
    }

    /// The type of an entity that the runtime keeps something about.
    pub fn entity_type(&self, entity: EntityId) -> Option<&EntityType> {
        self.slot(entity)?.entity_type.as_ref()
    }

    /// The script fields of an entity, also while it is made or destroyed.
    pub fn fields(&self, entity: EntityId) -> Option<HeapRef> {
        self.slot(entity)?.fields
    }

    /// The script fields of all entities, for the garbage collection.
    pub(crate) fn field_roots(&self) -> impl Iterator<Item = HeapRef> {
        self.entities.values().filter_map(|slot| slot.fields)
    }

    /// Of how many entities the runtime keeps something.
    pub fn len(&self) -> usize {
        self.entities.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entities.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GUARD: EntityId = EntityId::new(7, 3);

    #[test]
    fn script_fields_stay_until_the_end() {
        let mut registry = EntityRegistry::new();
        let guard = EntityType::new(1, 2);
        registry.begin_spawn(GUARD, guard.clone(), Some(HeapRef(5)), TaskId::new(0, 0));
        assert_eq!(registry.state(GUARD), Some(EntityState::Pending));
        assert_eq!(registry.pending_type(GUARD).ok(), Some(guard.clone()));
        registry.commit_init(GUARD);
        assert_eq!(registry.state(GUARD), Some(EntityState::Alive));
        assert!(registry.pending_type(GUARD).is_err());
        registry.begin_destroy(GUARD, Some(guard), false);
        assert_eq!(registry.state(GUARD), Some(EntityState::Destroying));
        assert_eq!(registry.fields(GUARD), Some(HeapRef(5)));
        assert_eq!(registry.field_roots().count(), 1);
        registry.end(GUARD);
        assert!(registry.is_empty());
    }

    #[test]
    fn without_script_fields_only_the_making_and_the_end_are_kept() {
        let mut registry = EntityRegistry::new();
        let cat = EntityType::new(1, 0);
        registry.begin_spawn(GUARD, cat.clone(), None, TaskId::new(0, 0));
        assert_eq!(registry.len(), 1);
        registry.commit_init(GUARD);
        assert!(registry.is_empty());
        registry.begin_destroy(GUARD, Some(cat.clone()), false);
        assert_eq!(registry.entity_type(GUARD), Some(&cat));
        registry.end(GUARD);
        assert!(registry.is_empty());
    }

    #[test]
    fn another_generation_is_another_entity() {
        let mut registry = EntityRegistry::new();
        registry.begin_spawn(
            GUARD,
            EntityType::new(1, 0),
            Some(HeapRef(5)),
            TaskId::new(0, 0),
        );
        assert_eq!(registry.state(EntityId::new(7, 4)), None);
    }
}
