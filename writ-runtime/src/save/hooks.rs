//! `on serialize` and `on deserialize` (spec 1.9, 1.15.6).

use writ_module::HookKind;
use writ_module::heap::read_string;

use super::{Program, SaveError};
use crate::aside::Failure;
use crate::entity::EntityState;
use crate::heap::HeapObject;
use crate::host::{LogLevel, RuntimeHost};
use crate::runtime::Runtime;
use crate::type_specs::entity_type_key;
use crate::value::{HeapRef, Value};

/// Call `on serialize` for everything that will be in the bytes. The runtime has a copy
/// of the state, and nothing that nobody reaches is in it.
pub(super) fn before_saving<H: RuntimeHost>(runtime: &mut Runtime<H>) -> Result<(), SaveError> {
    call(runtime, HookKind::Serialize, |_, type_name, failure| {
        let reason = failure.reason;
        Err(SaveError::Hook { type_name, reason })
    })
}

/// Call `on deserialize` for everything that was in the bytes. What is there stays, even if
/// its hook crashes.
pub(super) fn after_restoring<H: RuntimeHost>(runtime: &mut Runtime<H>) {
    let _ = call(runtime, HookKind::Deserialize, |host, name, failure| {
        // A crash is in the log already.
        if !failure.is_crash {
            let message = format!("`on deserialize` of `{name}`: {}", failure.reason);
            host.on_log(LogLevel::Error, &message);
        }
        Ok(())
    });
}

/// Call a hook of all objects, the oldest first, and then of all living entities.
fn call<H: RuntimeHost>(
    runtime: &mut Runtime<H>,
    kind: HookKind,
    failed: impl Fn(&mut H, String, Failure) -> Result<(), SaveError>,
) -> Result<(), SaveError> {
    let Program {
        serialize,
        deserialize,
        ..
    } = runtime.program();
    let hooks = match kind {
        HookKind::Serialize => serialize,
        _ => deserialize,
    };
    if hooks.is_empty() {
        return Ok(());
    }
    let mut calls = vec![];
    for object in (0..runtime.heap.object_count() as u32).map(HeapRef) {
        if let Ok(HeapObject::Struct { type_key, .. }) = runtime.heap.get_object(object)
            && let Some(hook) = hooks.get(type_key)
        {
            calls.push((*type_key, *hook, Value::Ref(object)));
        }
    }
    let mut entities = vec![];
    for (entity, slot) in &runtime.scheduler.entity_registry.entities {
        let key = slot.entity_type.as_ref().map(entity_type_key);
        if let (EntityState::Alive, Some(key)) = (slot.state, key)
            && let Some(hook) = hooks.get(&key)
        {
            entities.push((key, *hook, *entity));
        }
    }
    entities.sort_by_key(|(.., entity)| (entity.index, entity.generation));
    let entities = entities.into_iter();
    calls.extend(entities.map(|(key, hook, entity)| (key, hook, Value::Entity(entity))));

    runtime.scheduler.globals.steps_left = runtime.start_limit;
    for (type_key, (module_idx, method_idx), value) in calls {
        // An earlier hook may have destroyed the entity.
        if let Value::Entity(entity) = value
            && runtime.scheduler.entity_registry.state(entity).is_none()
        {
            continue;
        }
        if let Err(failure) = runtime.run_aside(module_idx, method_idx, vec![value]) {
            let module = &runtime.domain.modules[(type_key >> 16) as usize].module;
            let name = module.type_defs[(type_key & 0xffff) as usize].name;
            let name = read_string(&module.string_heap, name).unwrap_or("?");
            failed(&mut runtime.host, name.to_string(), failure)?;
        }
    }
    runtime.scheduler.globals.steps_left = None;
    Ok(())
}
