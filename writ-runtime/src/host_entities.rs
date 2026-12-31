//! A list of entities for a host that has none of its own, such as a command line or a test.

use std::collections::BTreeMap;

use crate::entity::{ComponentType, ComponentValues, EntityType};
use crate::host::{HostError, HostRequest, HostResponse};
use crate::value::{EntityId, Value};

#[derive(Debug, Clone, Default)]
struct HostEntity {
    entity_type: Option<EntityType>,
    components: Vec<ComponentValues>,
}

/// Makes entities and answers the questions about them. A host with a world of its own
/// answers with the things of this world instead.
#[derive(Debug, Clone, Default)]
pub struct HostEntities {
    /// In the order in which they were made. Without a type, it is one that has no type of
    /// its own in Writ.
    entities: BTreeMap<u32, HostEntity>,
    /// No number is used twice, so that a handle never names another entity.
    next: u32,
}

impl HostEntities {
    /// Make an entity, as a host does that has one without a script.
    pub fn add(&mut self, entity_type: Option<EntityType>) -> EntityId {
        self.add_with(entity_type, vec![])
    }

    /// Like `add`, with these components.
    pub fn add_with(
        &mut self,
        entity_type: Option<EntityType>,
        components: Vec<ComponentValues>,
    ) -> EntityId {
        let number = self.next;
        self.next += 1;
        let entity = HostEntity {
            entity_type,
            components,
        };
        self.entities.insert(number, entity);
        EntityId::new(number, 0)
    }

    /// End an entity without telling the runtime. Gives whether it was there.
    pub fn remove(&mut self, entity: EntityId) -> bool {
        self.contains(entity) && self.entities.remove(&entity.index).is_some()
    }

    pub fn contains(&self, entity: EntityId) -> bool {
        entity.generation == 0 && self.entities.contains_key(&entity.index)
    }

    pub fn iter(&self) -> impl Iterator<Item = EntityId> {
        self.entities.keys().map(|number| EntityId::new(*number, 0))
    }

    pub fn len(&self) -> usize {
        self.entities.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entities.is_empty()
    }

    /// The type of an entity, if it is there and has one.
    pub fn entity_type(&self, entity: EntityId) -> Option<&EntityType> {
        let found = self.entities.get(&entity.index)?;
        found
            .entity_type
            .as_ref()
            .filter(|_| entity.generation == 0)
    }

    fn entity(&mut self, entity: EntityId) -> Result<&mut HostEntity, HostError> {
        let found = self.entities.get_mut(&entity.index);
        found
            .filter(|_| entity.generation == 0)
            .ok_or_else(|| HostError::Failed("there is no such entity".into()))
    }

    fn fields(
        &mut self,
        entity: EntityId,
        component: &ComponentType,
    ) -> Result<&mut Vec<(usize, Value)>, HostError> {
        let mut components = self.entity(entity)?.components.iter_mut();
        let found = components.find(|one| one.component == *component);
        found
            .map(|found| &mut found.fields)
            .ok_or_else(|| HostError::Failed("the entity has no such component".into()))
    }

    /// The values of the components, for `RuntimeHost::held_values`.
    pub fn held_values(&self) -> Vec<Value> {
        let components = self.entities.values().flat_map(|one| &one.components);
        let fields = components.flat_map(|one| &one.fields);
        fields.map(|(_, value)| *value).collect()
    }

    /// The answer to a request about entities. `None` if it is about something else.
    pub fn answer(&mut self, request: &HostRequest) -> Option<HostResponse> {
        Some(match request {
            HostRequest::EntitySpawn {
                entity_type,
                components,
                ..
            } => {
                let made = self.add_with(Some(entity_type.clone()), components.clone());
                HostResponse::EntityHandle(made)
            }
            HostRequest::InitEntity { .. } => HostResponse::Confirmed,
            HostRequest::DestroyEntity { entity, .. } => {
                self.remove(*entity);
                HostResponse::Confirmed
            }
            HostRequest::EntityAlive { entity, .. } => {
                HostResponse::Value(Value::Bool(self.contains(*entity)))
            }
            HostRequest::EntityTypeOf { entity, .. } => match self.entity(*entity) {
                Ok(found) => HostResponse::EntityType(found.entity_type.clone()),
                Err(error) => HostResponse::Error(error),
            },
            HostRequest::GetComponent {
                entity, component, ..
            } => match self.entity(*entity) {
                Ok(found)
                    if found
                        .components
                        .iter()
                        .any(|one| one.component == *component) =>
                {
                    HostResponse::Confirmed
                }
                Ok(_) => HostResponse::Value(Value::Void),
                Err(error) => HostResponse::Error(error),
            },
            HostRequest::FieldRead {
                entity,
                component,
                field,
                ..
            } => match self.fields(*entity, component) {
                Ok(fields) => match fields.iter().find(|(place, _)| place == field) {
                    Some((_, value)) => HostResponse::Value(*value),
                    None => failed("the field never got a value"),
                },
                Err(error) => HostResponse::Error(error),
            },
            HostRequest::FieldWrite {
                entity,
                component,
                field,
                value,
                ..
            } => match self.fields(*entity, component) {
                Ok(fields) => {
                    fields.retain(|(place, _)| place != field);
                    fields.push((*field, *value));
                    HostResponse::Confirmed
                }
                Err(error) => HostResponse::Error(error),
            },
            HostRequest::FindEntities { entity_type, .. } => {
                let of_type = self
                    .entities
                    .iter()
                    .filter(|(_, found)| entity_type.is_none() || found.entity_type == *entity_type)
                    .map(|(number, _)| EntityId::new(*number, 0));
                HostResponse::Entities(of_type.collect())
            }
            _ => return None,
        })
    }
}

fn failed(message: &str) -> HostResponse {
    HostResponse::Error(HostError::Failed(message.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_handle_never_names_another_entity() {
        let mut entities = HostEntities::default();
        let first = entities.add(None);
        assert!(entities.remove(first));
        assert!(!entities.remove(first));
        let second = entities.add(None);
        assert_ne!(first, second);
        assert!(!entities.contains(first) && entities.contains(second));
        assert_eq!(entities.iter().collect::<Vec<_>>(), [second]);
    }
}
