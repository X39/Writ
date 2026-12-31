//! A list of entities for a host that has none of its own, such as a command line or a test.

use std::collections::BTreeMap;

use crate::entity::EntityType;
use crate::host::{HostError, HostRequest, HostResponse};
use crate::value::{EntityId, Value};

/// Makes entities and answers the questions about them. A host with a world of its own
/// answers with the things of this world instead.
#[derive(Debug, Clone, Default)]
pub struct HostEntities {
    /// In the order in which they were made. Without a type, it is one that has no type of
    /// its own in Writ.
    entities: BTreeMap<u32, Option<EntityType>>,
    /// No number is used twice, so that a handle never names another entity.
    next: u32,
}

impl HostEntities {
    /// Make an entity, as a host does that has one without a script.
    pub fn add(&mut self, entity_type: Option<EntityType>) -> EntityId {
        let number = self.next;
        self.next += 1;
        self.entities.insert(number, entity_type);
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

    /// The answer to a request about entities. `None` if it is about something else.
    pub fn answer(&mut self, request: &HostRequest) -> Option<HostResponse> {
        Some(match request {
            HostRequest::EntitySpawn { entity_type, .. } => {
                HostResponse::EntityHandle(self.add(Some(entity_type.clone())))
            }
            HostRequest::InitEntity { .. } => HostResponse::Confirmed,
            HostRequest::DestroyEntity { entity, .. } => {
                self.remove(*entity);
                HostResponse::Confirmed
            }
            HostRequest::EntityAlive { entity, .. } => {
                HostResponse::Value(Value::Bool(self.contains(*entity)))
            }
            HostRequest::EntityTypeOf { entity, .. } => match self.entities.get(&entity.index) {
                Some(entity_type) if entity.generation == 0 => {
                    HostResponse::EntityType(entity_type.clone())
                }
                _ => HostResponse::Error(HostError::Failed("there is no such entity".into())),
            },
            HostRequest::FindEntities { entity_type, .. } => {
                let of_type = self
                    .entities
                    .iter()
                    .filter(|(_, found)| entity_type.is_none() || *found == entity_type)
                    .map(|(number, _)| EntityId::new(*number, 0));
                HostResponse::Entities(of_type.collect())
            }
            _ => return None,
        })
    }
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
