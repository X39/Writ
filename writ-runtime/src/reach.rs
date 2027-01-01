//! What can still be reached from some values: objects, tasks and entities.

use rustc_hash::{FxHashMap, FxHashSet};

use crate::gc::GcHeap;
use crate::scheduler::Scheduler;
use crate::task::Task;
use crate::value::{EntityId, HeapRef, TaskId, Value, unpack_task_id};

pub(crate) struct Reached<'a> {
    known_tasks: &'a FxHashMap<TaskId, Task>,
    pub(crate) tasks: FxHashSet<TaskId>,
    new_tasks: Vec<TaskId>,
    pub(crate) objects: FxHashSet<HeapRef>,
    new_objects: Vec<HeapRef>,
    pub(crate) entities: FxHashSet<EntityId>,
    new_entities: Vec<EntityId>,
}

impl<'a> Reached<'a> {
    /// The globals, every task that is not done, and those that the host has started and
    /// can still ask for.
    pub(crate) fn from(scheduler: &'a Scheduler) -> Self {
        let mut found = Self {
            known_tasks: &scheduler.tasks,
            tasks: FxHashSet::default(),
            new_tasks: vec![],
            objects: FxHashSet::default(),
            new_objects: vec![],
            entities: FxHashSet::default(),
            new_entities: vec![],
        };
        for task in scheduler.tasks.values() {
            if !task.is_done() || (task.parent_id.is_none() && !task.is_finalizer) {
                found.task(task.id);
            }
        }
        let globals = scheduler.globals.values.iter().flatten();
        globals.for_each(|value| found.value(value));
        found
    }

    fn task(&mut self, task: TaskId) {
        if self.tasks.insert(task) {
            self.new_tasks.push(task);
        }
    }

    pub(crate) fn object(&mut self, object: HeapRef) {
        if self.objects.insert(object) {
            self.new_objects.push(object);
        }
    }

    pub(crate) fn value(&mut self, value: &Value) {
        match value {
            Value::Ref(object) | Value::Struct { href: object, .. } => self.object(*object),
            Value::Entity(entity) | Value::Component { entity, .. } => {
                if self.entities.insert(*entity) {
                    self.new_entities.push(*entity);
                }
            }
            // The handle of a task looks like any other number.
            Value::Int(_) => {
                let task = unpack_task_id(value);
                let task = task.filter(|task| self.known_tasks.contains_key(task));
                task.into_iter().for_each(|task| self.task(task));
            }
            _ => {}
        }
    }

    /// Go on with what was found until there is nothing new. An entity leads to its script
    /// fields if `fields_of` gives them. An object that is not there any more is an error.
    pub(crate) fn follow(
        &mut self,
        heap: &dyn GcHeap,
        fields_of: impl Fn(EntityId) -> Option<HeapRef>,
    ) -> Result<(), HeapRef> {
        loop {
            if let Some(task) = self.new_tasks.pop() {
                self.known_tasks[&task].for_each_value(|value| self.value(value));
            } else if let Some(entity) = self.new_entities.pop() {
                let fields = fields_of(entity);
                fields.into_iter().for_each(|object| self.object(object));
            } else if let Some(reference) = self.new_objects.pop() {
                let object = heap.get_object(reference).map_err(|_| reference)?;
                object.values().iter().for_each(|value| self.value(value));
            } else {
                return Ok(());
            }
        }
    }
}
