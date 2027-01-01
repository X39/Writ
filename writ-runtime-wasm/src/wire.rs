use serde::{Deserialize, Serialize};
use writ_runtime::host::HostError;
use writ_runtime::{
    ComponentType, ComponentValues, EntityId, EntityType, HostRequest, HostResponse, Runtime,
    RuntimeHost, Shown, ShownValue, TaskId, Value,
};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum WireValue {
    Void,
    Int {
        value: String,
    },
    Float {
        value: f64,
    },
    Bool {
        value: bool,
    },
    String {
        value: String,
    },
    Entity {
        index: u32,
        generation: u32,
    },
    /// Heap objects other than strings deliberately remain opaque at the JS boundary.
    Opaque {
        display: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WireHandle {
    pub index: u32,
    pub generation: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum WireResponse {
    Value {
        value: WireValue,
    },
    Entity {
        index: u32,
        generation: u32,
    },
    /// The answer to `findEntities`.
    Entities {
        entities: Vec<WireHandle>,
    },
    /// The answer to `entityTypeOf`. Without a type, the entity has none of its own in Writ.
    #[serde(rename_all = "camelCase")]
    EntityType {
        entity_type: Option<WireEntityType>,
    },
    Confirmed,
    Deferred,
    Error {
        message: String,
    },
}

/// An entity type of the loaded program. The host only has to give the name back.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WireEntityType {
    /// With its namespace, such as `npc::Guard`.
    pub name: String,
}

/// With which values a component of a new entity starts. The host chooses the values of
/// the fields that are not here.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WireComponentValues {
    /// With its namespace, such as `body::Health`.
    pub name: String,
    pub fields: Vec<WireComponentField>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WireComponentField {
    pub name: String,
    pub value: WireValue,
}

/// A struct or a class with all that is in it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WireShown {
    /// With its namespace, such as `writ::Choice`.
    pub type_name: String,
    /// The names of its type arguments, or null if the runtime does not know them.
    pub type_args: Option<Vec<String>>,
    pub fields: Vec<WireShownField>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WireShownField {
    pub name: String,
    pub value: WireShownValue,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum WireShownValue {
    Null,
    Int {
        value: String,
    },
    Float {
        value: f64,
    },
    Bool {
        value: bool,
    },
    String {
        value: String,
    },
    Entity {
        index: u32,
        generation: u32,
    },
    Object {
        value: WireShown,
    },
    #[serde(rename_all = "camelCase")]
    Variant {
        type_name: String,
        /// Counted from 0.
        variant: u16,
        name: String,
        values: Vec<WireShownValue>,
    },
    Array {
        values: Vec<WireShownValue>,
    },
    /// What only the script can use, such as a function.
    Opaque,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WireRequest {
    pub id: u32,
    pub task: WireHandle,
    #[serde(flatten)]
    pub operation: WireOperation,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum WireOperation {
    ExternCall {
        name: String,
        extern_index: u32,
        args: Vec<WireValue>,
    },
    /// The answer is a value: the number of the selected option, or void if none is. For a
    /// kind that the host does not know, it is an error that names the type.
    Choice {
        /// Without its `options`.
        kind: WireShown,
        /// Each without its `body`.
        options: Vec<WireShown>,
    },
    EntitySpawn {
        entity_type: WireEntityType,
        /// The script fields, in the order of their declaration.
        fields: Vec<WireValue>,
        components: Vec<WireComponentValues>,
    },
    /// Without a type, all entities.
    FindEntities {
        entity_type: Option<WireEntityType>,
    },
    EntityAlive {
        entity: WireHandle,
    },
    EntityTypeOf {
        entity: WireHandle,
    },
    FieldRead {
        entity: WireHandle,
        /// The name of the component type with its namespace, such as `body::Health`.
        component: String,
        /// The name of the field.
        field: String,
    },
    FieldWrite {
        entity: WireHandle,
        component: String,
        field: String,
        value: WireValue,
    },
    GetComponent {
        entity: WireHandle,
        component: String,
        optional: bool,
    },
    InitEntity {
        entity: WireHandle,
    },
    DestroyEntity {
        entity: WireHandle,
    },
    Join {
        target_task: WireHandle,
    },
}

pub fn value_to_wire<H: RuntimeHost>(runtime: &Runtime<H>, value: Value) -> WireValue {
    match value {
        Value::Void => WireValue::Void,
        Value::Int(value) => WireValue::Int {
            value: value.to_string(),
        },
        Value::Float(value) => WireValue::Float { value },
        Value::Bool(value) => WireValue::Bool { value },
        Value::Entity(entity) => WireValue::Entity {
            index: entity.index,
            generation: entity.generation,
        },
        Value::Ref(reference) => runtime
            .heap()
            .read_string(reference)
            .map(|value| WireValue::String {
                value: value.to_owned(),
            })
            .unwrap_or_else(|_| WireValue::Opaque {
                display: "<heap value>".into(),
            }),
        Value::Component { entity, .. } => WireValue::Opaque {
            display: format!("<component of entity {}>", entity.index),
        },
        Value::Struct { type_idx, .. } => WireValue::Opaque {
            display: format!("<struct@{type_idx}>"),
        },
    }
}

pub fn value_from_wire<H: RuntimeHost>(
    runtime: &mut Runtime<H>,
    value: WireValue,
) -> Result<Value, String> {
    match value {
        WireValue::Void => Ok(Value::Void),
        WireValue::Int { value } => value
            .parse::<i64>()
            .map(Value::Int)
            .map_err(|_| format!("invalid signed 64-bit integer '{value}'")),
        WireValue::Float { value } if value.is_finite() => Ok(Value::Float(value)),
        WireValue::Float { .. } => Err("float must be finite".into()),
        WireValue::Bool { value } => Ok(Value::Bool(value)),
        WireValue::String { value } => Ok(Value::Ref(runtime.heap_mut().alloc_string(&value))),
        WireValue::Entity { index, generation } => {
            Ok(Value::Entity(EntityId::new(index, generation)))
        }
        WireValue::Opaque { .. } => Err("opaque heap values cannot be passed into the VM".into()),
    }
}

pub fn response_from_wire<H: RuntimeHost>(
    runtime: &mut Runtime<H>,
    response: WireResponse,
) -> Result<HostResponse, String> {
    match response {
        WireResponse::Value { value } => value_from_wire(runtime, value).map(HostResponse::Value),
        WireResponse::Entity { index, generation } => {
            Ok(HostResponse::EntityHandle(EntityId::new(index, generation)))
        }
        WireResponse::Entities { entities } => Ok(HostResponse::Entities(
            entities
                .iter()
                .map(|one| EntityId::new(one.index, one.generation))
                .collect(),
        )),
        WireResponse::EntityType { entity_type: None } => Ok(HostResponse::EntityType(None)),
        WireResponse::EntityType {
            entity_type: Some(WireEntityType { name }),
        } => match runtime.domain().find_entity_type(&name) {
            Some(entity_type) => Ok(HostResponse::EntityType(Some(entity_type))),
            None => Err(format!("there is no entity type '{name}'")),
        },
        WireResponse::Confirmed => Ok(HostResponse::Confirmed),
        WireResponse::Deferred => Ok(HostResponse::Suspend),
        WireResponse::Error { message } => Ok(HostResponse::Error(HostError::Failed(message))),
    }
}

pub fn request_to_wire<H: RuntimeHost>(
    runtime: &Runtime<H>,
    id: u32,
    request: &HostRequest,
    extern_names: &[String],
) -> WireRequest {
    let (task_id, operation) = match request {
        HostRequest::ExternCall {
            task_id,
            extern_idx,
            args,
            ..
        } => (
            *task_id,
            WireOperation::ExternCall {
                name: extern_names
                    .get(((*extern_idx & 0x00ff_ffff) as usize).saturating_sub(1))
                    .cloned()
                    .unwrap_or_else(|| format!("extern#{extern_idx}")),
                extern_index: (((*extern_idx & 0x00ff_ffff) as usize).saturating_sub(1)) as u32,
                args: args
                    .iter()
                    .copied()
                    .map(|v| value_to_wire(runtime, v))
                    .collect(),
            },
        ),
        HostRequest::Choice {
            task_id,
            kind,
            options,
        } => (
            *task_id,
            WireOperation::Choice {
                kind: shown_to_wire(kind),
                options: options.iter().map(shown_to_wire).collect(),
            },
        ),
        HostRequest::EntitySpawn {
            task_id,
            entity_type,
            fields,
            components,
        } => (
            *task_id,
            WireOperation::EntitySpawn {
                entity_type: entity_type_to_wire(runtime, entity_type),
                fields: fields
                    .iter()
                    .map(|value| value_to_wire(runtime, *value))
                    .collect(),
                components: components
                    .iter()
                    .map(|values| components_to_wire(runtime, values))
                    .collect(),
            },
        ),
        HostRequest::FindEntities {
            task_id,
            entity_type,
        } => (
            *task_id,
            WireOperation::FindEntities {
                entity_type: entity_type
                    .as_ref()
                    .map(|found| entity_type_to_wire(runtime, found)),
            },
        ),
        HostRequest::EntityAlive { task_id, entity } => (
            *task_id,
            WireOperation::EntityAlive {
                entity: handle(*entity),
            },
        ),
        HostRequest::EntityTypeOf { task_id, entity } => (
            // Only a task can wait, and only what a task waits for gets here.
            task_id.unwrap_or(TaskId::new(u32::MAX, 0)),
            WireOperation::EntityTypeOf {
                entity: handle(*entity),
            },
        ),
        HostRequest::FieldRead {
            task_id,
            entity,
            component,
            field,
        } => (
            *task_id,
            WireOperation::FieldRead {
                entity: handle(*entity),
                component: component_name(runtime, component),
                field: field_name(runtime, component, *field),
            },
        ),
        HostRequest::FieldWrite {
            task_id,
            entity,
            component,
            field,
            value,
        } => (
            *task_id,
            WireOperation::FieldWrite {
                entity: handle(*entity),
                component: component_name(runtime, component),
                field: field_name(runtime, component, *field),
                value: value_to_wire(runtime, *value),
            },
        ),
        HostRequest::GetComponent {
            task_id,
            entity,
            component,
            optional,
        } => (
            *task_id,
            WireOperation::GetComponent {
                entity: handle(*entity),
                component: component_name(runtime, component),
                optional: *optional,
            },
        ),
        HostRequest::InitEntity { task_id, entity } => (
            *task_id,
            WireOperation::InitEntity {
                entity: handle(*entity),
            },
        ),
        HostRequest::DestroyEntity { task_id, entity } => (
            *task_id,
            WireOperation::DestroyEntity {
                entity: handle(*entity),
            },
        ),
        HostRequest::Join {
            task_id,
            target_task,
        } => (
            *task_id,
            WireOperation::Join {
                target_task: handle(*target_task),
            },
        ),
    };
    WireRequest {
        id,
        task: handle(task_id),
        operation,
    }
}

fn shown_to_wire(shown: &Shown) -> WireShown {
    let field = |(name, value): &(String, ShownValue)| WireShownField {
        name: name.clone(),
        value: shown_value_to_wire(value),
    };
    WireShown {
        type_name: shown.type_name.clone(),
        type_args: shown.type_args.clone(),
        fields: shown.fields.iter().map(field).collect(),
    }
}

fn shown_value_to_wire(value: &ShownValue) -> WireShownValue {
    let all = |values: &[ShownValue]| values.iter().map(shown_value_to_wire).collect();
    match value {
        ShownValue::Null => WireShownValue::Null,
        ShownValue::Int(number) => WireShownValue::Int {
            value: number.to_string(),
        },
        ShownValue::Float(value) => WireShownValue::Float { value: *value },
        ShownValue::Bool(value) => WireShownValue::Bool { value: *value },
        ShownValue::String(text) => WireShownValue::String {
            value: text.clone(),
        },
        ShownValue::Entity(entity) => WireShownValue::Entity {
            index: entity.index,
            generation: entity.generation,
        },
        ShownValue::Object(shown) => WireShownValue::Object {
            value: shown_to_wire(shown),
        },
        ShownValue::Variant {
            type_name,
            variant,
            name,
            values,
        } => WireShownValue::Variant {
            type_name: type_name.clone(),
            variant: *variant,
            name: name.clone(),
            values: all(values),
        },
        ShownValue::Array(values) => WireShownValue::Array {
            values: all(values),
        },
        ShownValue::Opaque => WireShownValue::Opaque,
    }
}

fn entity_type_to_wire<H: RuntimeHost>(
    runtime: &Runtime<H>,
    entity_type: &EntityType,
) -> WireEntityType {
    let name = runtime.domain().entity_type_name(entity_type);
    WireEntityType {
        name: name.unwrap_or_default(),
    }
}

fn components_to_wire<H: RuntimeHost>(
    runtime: &Runtime<H>,
    values: &ComponentValues,
) -> WireComponentValues {
    let field = |(place, value): &(usize, Value)| WireComponentField {
        name: field_name(runtime, &values.component, *place),
        value: value_to_wire(runtime, *value),
    };
    WireComponentValues {
        name: component_name(runtime, &values.component),
        fields: values.fields.iter().map(field).collect(),
    }
}

fn component_name<H: RuntimeHost>(runtime: &Runtime<H>, component: &ComponentType) -> String {
    let name = runtime.domain().component_type_name(component);
    name.unwrap_or_default()
}

fn field_name<H: RuntimeHost>(
    runtime: &Runtime<H>,
    component: &ComponentType,
    field: usize,
) -> String {
    let name = runtime.domain().component_field_name(component, field);
    name.unwrap_or_default().to_string()
}

fn handle<T>(value: writ_runtime::GenHandle<T>) -> WireHandle {
    WireHandle {
        index: value.index,
        generation: value.generation,
    }
}
