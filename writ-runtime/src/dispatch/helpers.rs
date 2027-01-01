use crate::gc::GcHeap;
use crate::heap::HeapObject;
use crate::loader::LoadedModule;
use crate::value::{EntityId, HeapRef, Value};

#[inline(always)]
pub(super) fn extract_int(val: &Value) -> i64 {
    match val {
        Value::Int(n) => *n,
        _ => 0,
    }
}

#[inline(always)]
pub(super) fn extract_float(val: &Value) -> f64 {
    match val {
        Value::Float(f) => *f,
        _ => 0.0,
    }
}

#[inline(always)]
pub(super) fn extract_bool(val: &Value) -> bool {
    match val {
        Value::Bool(b) => *b,
        _ => false,
    }
}

#[inline(always)]
pub(super) fn extract_ref(val: &Value) -> HeapRef {
    match val {
        Value::Ref(href) => *href,
        _ => HeapRef(u32::MAX), // Will cause error on use
    }
}

#[inline(always)]
pub(super) fn extract_entity(val: &Value) -> EntityId {
    match val {
        Value::Entity(eid) => *eid,
        _ => EntityId::new(u32::MAX, 0),
    }
}

/// The places `start..end` of something with `len` places.
pub(super) fn places(start: i64, end: i64, len: usize) -> Result<std::ops::Range<usize>, String> {
    match (usize::try_from(start), usize::try_from(end)) {
        (Ok(from), Ok(to)) if from <= to && to <= len => Ok(from..to),
        _ => Err(format!("range {start}..{end} out of bounds (len {len})")),
    }
}

/// The places that a `Range<int>` value names.
pub(super) fn places_of(
    range: &Value,
    len: usize,
    heap: &dyn GcHeap,
) -> Result<std::ops::Range<usize>, String> {
    let fields = match range {
        Value::Struct { href, .. } => match heap.get_object(*href) {
            Ok(HeapObject::Struct { fields, .. }) => fields.as_slice(),
            _ => &[],
        },
        _ => &[],
    };
    let &[
        Value::Int(start),
        Value::Int(end),
        Value::Bool(start_inclusive),
        Value::Bool(end_inclusive),
    ] = fields
    else {
        return Err("the index is not a Range<int>".into());
    };
    let start = start.saturating_add(i64::from(!start_inclusive));
    places(start, end.saturating_add(i64::from(end_inclusive)), len)
}

/// Return the exact number of fields owned by a resolved, zero-based TypeDef.
///
/// Loaded modules normally satisfy these invariants already. Keeping the
/// calculation checked here prevents dispatch from inventing an object layout
/// if malformed metadata is ever supplied programmatically.
pub(super) fn get_type_field_count(
    module: &writ_module::Module,
    type_def_idx: usize,
) -> Result<usize, String> {
    let type_def = module
        .type_defs
        .get(type_def_idx)
        .ok_or_else(|| format!("TypeDef row {} is out of range", type_def_idx + 1))?;
    let field_start = type_def.field_list.checked_sub(1).ok_or_else(|| {
        format!(
            "TypeDef row {} has invalid zero field_list",
            type_def_idx + 1
        )
    })? as usize;
    let field_end = if type_def_idx + 1 < module.type_defs.len() {
        module.type_defs[type_def_idx + 1]
            .field_list
            .checked_sub(1)
            .ok_or_else(|| {
                format!(
                    "TypeDef row {} has invalid zero field_list",
                    type_def_idx + 2
                )
            })? as usize
    } else {
        module.field_defs.len()
    };
    if field_start > field_end || field_end > module.field_defs.len() {
        return Err(format!(
            "TypeDef row {} has invalid field range {field_start}..{field_end} for {} FieldDef row(s)",
            type_def_idx + 1,
            module.field_defs.len()
        ));
    }
    Ok(field_end - field_start)
}

/// Copy a struct, with the structs in its `mut` fields. Other values are shared, as is a
/// struct that cannot change.
pub(super) fn copy_value(value: Value, heap: &mut dyn GcHeap, modules: &[LoadedModule]) -> Value {
    let Value::Struct { type_idx, href } = value else {
        return value;
    };
    let Ok(HeapObject::Struct {
        type_key,
        type_spec,
        fields,
    }) = heap.get_object(href)
    else {
        return value;
    };
    let module = modules.get((*type_key >> 16) as usize);
    let mutable = module.and_then(|module| module.mutable_fields.get(*type_key as usize & 0xffff));
    let Some(mutable) = mutable.filter(|mutable| !mutable.is_empty()) else {
        return value;
    };
    let (type_key, type_spec, mut fields) = (*type_key, *type_spec, fields.clone());
    for &at in mutable {
        fields[at] = copy_value(fields[at], heap, modules);
    }
    let href = heap.alloc_struct_initialized(type_key, type_spec, fields);
    Value::Struct { type_idx, href }
}

/// Copy the structs among the elements of an array.
pub(super) fn copy_values(values: &mut [Value], heap: &mut dyn GcHeap, modules: &[LoadedModule]) {
    for value in values {
        *value = copy_value(*value, heap, modules);
    }
}
