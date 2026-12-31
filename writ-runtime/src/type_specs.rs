//! Safe TypeSpec decoding and canonical runtime identities.

use rustc_hash::FxHashMap;
use writ_module::MetadataToken;
use writ_module::signature::TypeSignature;

use crate::entity::EntityType;
use crate::full_type::FullType;
use crate::loader::LoadedModule;

pub(crate) const MAX_RESOLUTION_DEPTH: usize = 64;
const INVALID_KEY: u32 = u32::MAX;
/// Tagged domain-wide identity. TypeDef row 0 and ContractDef row 0 in the
/// same module must remain distinct when comparing method signatures.
type NominalKey = (u8, usize, usize);

#[derive(Clone, Copy)]
pub(crate) enum NominalSpace {
    Type,
    Contract,
    /// Method signatures may contain both concrete types and contracts.
    Any,
}

/// Whether there is such an entity type.
pub(crate) fn is_entity_type(entity_type: &EntityType, modules: &[LoadedModule]) -> bool {
    modules
        .get(entity_type.module_idx)
        .and_then(|loaded| loaded.module.type_defs.get(entity_type.type_def_idx))
        .is_some_and(|def| {
            writ_module::TypeDefKind::from_u8(def.kind) == Some(writ_module::TypeDefKind::Entity)
        })
}

/// Whether it is the type `Entity`, which every entity has.
/// Whether the type has one type argument for each type parameter, and none is open.
pub(crate) fn is_full(entity_type: &EntityType, modules: &[LoadedModule]) -> bool {
    let module = &modules[entity_type.module_idx].module;
    let owner = MetadataToken::new(2, (entity_type.type_def_idx + 1) as u32);
    let params = module.generic_params.iter();
    let needed = params.filter(|param| param.owner == owner).count();
    entity_type.args.len() == needed && !entity_type.args.iter().any(FullType::is_open)
}

pub(crate) fn is_any_entity(entity_type: &EntityType, modules: &[LoadedModule]) -> bool {
    if entity_type.module_idx != 0 || !is_entity_type(entity_type, modules) {
        return false;
    }
    let module = &modules[0].module;
    let name = module.type_defs[entity_type.type_def_idx].name;
    writ_module::heap::read_string(&module.string_heap, name).is_ok_and(|name| name == "Entity")
}

/// The key of an entity type in the dispatch table.
pub(crate) fn entity_type_key(entity_type: &EntityType) -> u32 {
    ((entity_type.module_idx as u32) << 16) | entity_type.type_def_idx as u32
}

pub(crate) fn resolve_type_key(
    module_idx: usize,
    token: MetadataToken,
    modules: &[LoadedModule],
) -> u32 {
    resolve_type_location(module_idx, token, modules)
        .map(|(owner, row)| ((owner as u32) << 16) | row as u32)
        .unwrap_or(INVALID_KEY)
}

pub(crate) fn resolve_contract_key(
    module_idx: usize,
    token: MetadataToken,
    modules: &[LoadedModule],
) -> u32 {
    resolve_contract_location(module_idx, token, modules)
        .map(|(owner, row)| ((owner as u32) << 16) | row as u32)
        .unwrap_or(INVALID_KEY)
}

pub(crate) fn type_name(
    module_idx: usize,
    token: MetadataToken,
    modules: &[LoadedModule],
) -> String {
    let Some((owner, row)) = resolve_type_location(module_idx, token, modules) else {
        return String::new();
    };
    let Some(module) = modules.get(owner).map(|loaded| &loaded.module) else {
        return String::new();
    };
    let Some(type_def) = module.type_defs.get(row) else {
        return String::new();
    };
    writ_module::heap::read_string(&module.string_heap, type_def.name)
        .unwrap_or("")
        .to_string()
}

pub(crate) fn contract_method_count(
    module_idx: usize,
    token: MetadataToken,
    modules: &[LoadedModule],
) -> usize {
    let Some((owner, row)) = resolve_contract_location(module_idx, token, modules) else {
        return 0;
    };
    let Some(module) = modules.get(owner).map(|loaded| &loaded.module) else {
        return 0;
    };
    let Some(contract) = module.contract_defs.get(row) else {
        return 0;
    };
    let start = contract.method_list.saturating_sub(1) as usize;
    let end = module
        .contract_defs
        .get(row + 1)
        .map(|next| next.method_list.saturating_sub(1) as usize)
        .unwrap_or(module.contract_methods.len());
    end.saturating_sub(start)
        .min(module.contract_methods.len().saturating_sub(start))
}

/// Return a stable legacy discriminator for a TypeSpec shape.
///
/// Structural dispatch does not depend on this hash. It remains available for
/// compatibility lookups and hashes open patterns (including GenericParam
/// ordinals) rather than collapsing every pattern to zero. Named constructors
/// must resolve to canonical global identities; unresolved descriptors fail
/// closed with zero.
pub(crate) fn specialization_hash(
    module_idx: usize,
    token: MetadataToken,
    modules: &[LoadedModule],
) -> u32 {
    specialization_hash_for(module_idx, token, modules, NominalSpace::Contract)
}

pub(crate) fn specialization_hash_for(
    module_idx: usize,
    token: MetadataToken,
    modules: &[LoadedModule],
    space: NominalSpace,
) -> u32 {
    if token.table_id() != 4 {
        return 0;
    }
    let Some(signature) = type_spec_signature(module_idx, token, modules) else {
        return 0;
    };
    let mut hash = 0x811c_9dc5;
    if !hash_signature(&signature, module_idx, modules, space, &mut hash) {
        return 0;
    }
    if hash == 0 { 1 } else { hash }
}

pub(crate) fn type_spec_signature(
    module_idx: usize,
    token: MetadataToken,
    modules: &[LoadedModule],
) -> Option<TypeSignature> {
    if token.table_id() != 4 {
        return None;
    }
    let module = &modules.get(module_idx)?.module;
    let row = token.row_index()?.checked_sub(1)? as usize;
    let type_spec = module.type_specs.get(row)?;
    let blob = writ_module::heap::read_blob(&module.blob_heap, type_spec.signature).ok()?;
    writ_module::signature::decode_type_signature(blob).ok()
}

pub(crate) fn resolve_type_location(
    module_idx: usize,
    token: MetadataToken,
    modules: &[LoadedModule],
) -> Option<(usize, usize)> {
    resolve_type_location_inner(module_idx, token, modules, 0)
}

fn resolve_type_location_inner(
    module_idx: usize,
    token: MetadataToken,
    modules: &[LoadedModule],
    depth: usize,
) -> Option<(usize, usize)> {
    if depth >= MAX_RESOLUTION_DEPTH {
        return None;
    }
    let loaded = modules.get(module_idx)?;
    let row = token.row_index()?.checked_sub(1)? as usize;
    match token.table_id() {
        2 => loaded.module.type_defs.get(row).map(|_| (module_idx, row)),
        3 => loaded
            .resolved_refs
            .types
            .get(&(row as u32))
            .map(|resolved| (resolved.module_idx, resolved.typedef_idx)),
        4 => match type_spec_signature(module_idx, token, modules)? {
            TypeSignature::Named(named) => {
                resolve_type_location_inner(module_idx, named, modules, depth + 1)
            }
            TypeSignature::Generic {
                namespace, name, ..
            } => find_type_location(module_idx, &namespace, &name, modules),
            _ => None,
        },
        _ => None,
    }
}

pub(crate) fn resolve_contract_location(
    module_idx: usize,
    token: MetadataToken,
    modules: &[LoadedModule],
) -> Option<(usize, usize)> {
    resolve_contract_location_inner(module_idx, token, modules, 0)
}

fn resolve_contract_location_inner(
    module_idx: usize,
    token: MetadataToken,
    modules: &[LoadedModule],
    depth: usize,
) -> Option<(usize, usize)> {
    if depth >= MAX_RESOLUTION_DEPTH {
        return None;
    }
    let loaded = modules.get(module_idx)?;
    let row = token.row_index()?.checked_sub(1)? as usize;
    match token.table_id() {
        10 => loaded
            .module
            .contract_defs
            .get(row)
            .map(|_| (module_idx, row)),
        3 => loaded
            .resolved_refs
            .contracts
            .get(&(row as u32))
            .map(|resolved| (resolved.module_idx, resolved.contractdef_idx)),
        4 => match type_spec_signature(module_idx, token, modules)? {
            TypeSignature::Named(named) => {
                resolve_contract_location_inner(module_idx, named, modules, depth + 1)
            }
            TypeSignature::Generic {
                namespace, name, ..
            } => find_contract_location(module_idx, &namespace, &name, modules),
            _ => None,
        },
        _ => None,
    }
}

pub(crate) fn find_type_location(
    module_idx: usize,
    namespace: &str,
    name: &str,
    modules: &[LoadedModule],
) -> Option<(usize, usize)> {
    let loaded = modules.get(module_idx)?;
    if let Some(row) = find_local_type(&loaded.module, namespace, name) {
        return Some((module_idx, row));
    }
    for (row, type_ref) in loaded.module.type_refs.iter().enumerate() {
        if token_name_matches(
            &loaded.module,
            type_ref.name,
            type_ref.namespace,
            namespace,
            name,
        ) {
            if let Some(resolved) = loaded.resolved_refs.types.get(&(row as u32)) {
                return Some((resolved.module_idx, resolved.typedef_idx));
            }
        }
    }
    None
}

pub(crate) fn find_contract_location(
    module_idx: usize,
    namespace: &str,
    name: &str,
    modules: &[LoadedModule],
) -> Option<(usize, usize)> {
    let loaded = modules.get(module_idx)?;
    if let Some(row) = find_local_contract(&loaded.module, namespace, name) {
        return Some((module_idx, row));
    }
    for (row, type_ref) in loaded.module.type_refs.iter().enumerate() {
        if token_name_matches(
            &loaded.module,
            type_ref.name,
            type_ref.namespace,
            namespace,
            name,
        ) {
            if let Some(resolved) = loaded.resolved_refs.contracts.get(&(row as u32)) {
                return Some((resolved.module_idx, resolved.contractdef_idx));
            }
        }
    }
    None
}

fn find_local_type(module: &writ_module::Module, namespace: &str, name: &str) -> Option<usize> {
    module.type_defs.iter().position(|type_def| {
        token_name_matches(module, type_def.name, type_def.namespace, namespace, name)
    })
}

fn find_local_contract(module: &writ_module::Module, namespace: &str, name: &str) -> Option<usize> {
    module.contract_defs.iter().position(|contract| {
        token_name_matches(module, contract.name, contract.namespace, namespace, name)
    })
}

fn token_name_matches(
    module: &writ_module::Module,
    name_offset: u32,
    namespace_offset: u32,
    namespace: &str,
    name: &str,
) -> bool {
    writ_module::heap::read_string(&module.string_heap, name_offset).ok() == Some(name)
        && writ_module::heap::read_string(&module.string_heap, namespace_offset).ok()
            == Some(namespace)
}

fn hash_signature(
    signature: &TypeSignature,
    module_idx: usize,
    modules: &[LoadedModule],
    space: NominalSpace,
    hash: &mut u32,
) -> bool {
    match signature {
        TypeSignature::Void => hash_byte(hash, 0x00),
        TypeSignature::Int => hash_byte(hash, 0x01),
        TypeSignature::Float => hash_byte(hash, 0x02),
        TypeSignature::Bool => hash_byte(hash, 0x03),
        TypeSignature::String => hash_byte(hash, 0x04),
        TypeSignature::Entity => hash_byte(hash, 0x05),
        TypeSignature::Named(token) => {
            hash_byte(hash, 0x10);
            let Some(key) = nominal_token_key(module_idx, *token, modules, space) else {
                return false;
            };
            hash_nominal_key(hash, key);
        }
        TypeSignature::Generic {
            namespace,
            name,
            args,
        } => {
            hash_byte(hash, 0x11);
            let Some(key) = constructor_key(module_idx, namespace, name, modules, space) else {
                return false;
            };
            hash_nominal_key(hash, key);
            hash_bytes(hash, &(args.len() as u32).to_le_bytes());
            for arg in args {
                if !hash_signature(arg, module_idx, modules, NominalSpace::Any, hash) {
                    return false;
                }
            }
        }
        TypeSignature::GenericParam(ordinal) => {
            hash_byte(hash, 0x12);
            hash_bytes(hash, &ordinal.to_le_bytes());
        }
        TypeSignature::Array(element) => {
            hash_byte(hash, 0x20);
            if !hash_signature(element, module_idx, modules, NominalSpace::Any, hash) {
                return false;
            }
        }
        TypeSignature::Function { params, ret } => {
            hash_byte(hash, 0x30);
            hash_bytes(hash, &(params.len() as u32).to_le_bytes());
            for param in params {
                if !hash_signature(param, module_idx, modules, NominalSpace::Any, hash) {
                    return false;
                }
            }
            if !hash_signature(ret, module_idx, modules, NominalSpace::Any, hash) {
                return false;
            }
        }
    }
    true
}

fn constructor_key(
    module_idx: usize,
    namespace: &str,
    name: &str,
    modules: &[LoadedModule],
    space: NominalSpace,
) -> Option<NominalKey> {
    match space {
        NominalSpace::Type => find_type_location(module_idx, namespace, name, modules)
            .map(|(owner, row)| (0, owner, row)),
        NominalSpace::Contract => find_contract_location(module_idx, namespace, name, modules)
            .map(|(owner, row)| (1, owner, row)),
        NominalSpace::Any => find_type_location(module_idx, namespace, name, modules)
            .map(|(owner, row)| (0, owner, row))
            .or_else(|| {
                find_contract_location(module_idx, namespace, name, modules)
                    .map(|(owner, row)| (1, owner, row))
            }),
    }
}

fn hash_nominal_key(hash: &mut u32, (kind, module_idx, row): NominalKey) {
    hash_byte(hash, kind);
    hash_bytes(hash, &(module_idx as u64).to_le_bytes());
    hash_bytes(hash, &(row as u64).to_le_bytes());
}

/// Whether a method is the one that a reference to it names. The parents are the types
/// that have the method, if they have type arguments.
#[allow(clippy::too_many_arguments)]
pub(crate) fn matches_method_specialization(
    pattern_parent: Option<&FullType>,
    actual_parent: Option<&FullType>,
    pattern_params: &[TypeSignature],
    pattern_ret: &TypeSignature,
    pattern_module: usize,
    actual_params: &[TypeSignature],
    actual_ret: &TypeSignature,
    actual_module: usize,
    modules: &[LoadedModule],
) -> bool {
    let mut bindings = FxHashMap::default();
    let fits_parent = match (pattern_parent, actual_parent) {
        (None, None) => true,
        (Some(pattern), Some(actual)) => pattern.matches(actual, &mut bindings),
        _ => false,
    };
    let of =
        |signature, module| FullType::of_signature(signature, module, NominalSpace::Any, modules);
    let mut fits = |pattern, actual| {
        let types = of(pattern, pattern_module).zip(of(actual, actual_module));
        types.is_some_and(|(pattern, actual)| pattern.matches(&actual, &mut bindings))
    };
    fits_parent
        && pattern_params.len() == actual_params.len()
        && pattern_params
            .iter()
            .zip(actual_params)
            .all(|(pattern, actual)| fits(pattern, actual))
        && fits(pattern_ret, actual_ret)
}

fn nominal_token_key(
    module_idx: usize,
    token: MetadataToken,
    modules: &[LoadedModule],
    space: NominalSpace,
) -> Option<NominalKey> {
    match space {
        NominalSpace::Type => {
            resolve_type_location(module_idx, token, modules).map(|(owner, row)| (0, owner, row))
        }
        NominalSpace::Contract => resolve_contract_location(module_idx, token, modules)
            .map(|(owner, row)| (1, owner, row)),
        NominalSpace::Any => resolve_type_location(module_idx, token, modules)
            .map(|(owner, row)| (0, owner, row))
            .or_else(|| {
                resolve_contract_location(module_idx, token, modules)
                    .map(|(owner, row)| (1, owner, row))
            }),
    }
}

fn hash_bytes(hash: &mut u32, bytes: &[u8]) {
    for byte in bytes {
        hash_byte(hash, *byte);
    }
}

fn hash_byte(hash: &mut u32, byte: u8) {
    *hash ^= u32::from(byte);
    *hash = hash.wrapping_mul(0x0100_0193);
}

#[cfg(test)]
mod tests {
    use super::*;
    use writ_module::ModuleBuilder;
    use writ_module::signature::{TypeSignature, encode_type_signature};

    #[test]
    fn malformed_and_out_of_range_type_specs_fail_closed() {
        let mut builder = ModuleBuilder::new("bad-typespec");
        let malformed = builder.add_type_spec(&[0xff]);
        let loaded = LoadedModule::from_module(builder.build()).unwrap();
        let modules = vec![loaded];

        for token in [malformed, MetadataToken::new(4, 999)] {
            assert_eq!(resolve_type_key(0, token, &modules), u32::MAX);
            assert_eq!(resolve_contract_key(0, token, &modules), u32::MAX);
            assert_eq!(type_name(0, token, &modules), "");
            assert_eq!(contract_method_count(0, token, &modules), 0);
            assert_eq!(specialization_hash(0, token, &modules), 0);
        }
    }

    #[test]
    fn open_generic_shapes_have_nonzero_distinct_legacy_hashes() {
        let mut builder = ModuleBuilder::new("open-typespec-hashes");
        builder.add_contract_def("Carries", "test");
        let direct = encode_type_signature(&TypeSignature::Generic {
            namespace: "test".to_string(),
            name: "Carries".to_string(),
            args: vec![TypeSignature::GenericParam(0)],
        })
        .unwrap();
        let array = encode_type_signature(&TypeSignature::Generic {
            namespace: "test".to_string(),
            name: "Carries".to_string(),
            args: vec![TypeSignature::Array(Box::new(TypeSignature::GenericParam(
                0,
            )))],
        })
        .unwrap();
        let direct = builder.add_type_spec(&direct);
        let array = builder.add_type_spec(&array);
        let modules = vec![LoadedModule::from_module(builder.build()).unwrap()];

        let direct_hash = specialization_hash(0, direct, &modules);
        let array_hash = specialization_hash(0, array, &modules);
        assert_ne!(direct_hash, 0);
        assert_ne!(array_hash, 0);
        assert_ne!(direct_hash, array_hash);
    }

    #[test]
    fn generic_constructor_does_not_resolve_through_unreferenced_sibling_module() {
        let mut consumer = ModuleBuilder::new("consumer");
        let signature = encode_type_signature(&TypeSignature::Generic {
            namespace: "sibling".to_string(),
            name: "Crate".to_string(),
            args: vec![TypeSignature::Int],
        })
        .unwrap();
        let type_spec = consumer.add_type_spec(&signature);

        let mut sibling = ModuleBuilder::new("sibling");
        sibling.add_type_def(
            "Crate",
            "sibling",
            writ_module::tables::TypeDefKind::Class,
            0,
        );

        let modules = vec![
            LoadedModule::from_module(consumer.build()).unwrap(),
            LoadedModule::from_module(sibling.build()).unwrap(),
        ];

        assert_eq!(
            specialization_hash_for(0, type_spec, &modules, NominalSpace::Type),
            0,
            "a TypeSpec must not bypass ModuleRef/TypeRef dependency boundaries"
        );
    }

    #[test]
    fn canonical_nominal_hash_does_not_truncate_metadata_rows() {
        let mut high_row = 0x811c_9dc5;
        hash_nominal_key(&mut high_row, (0, 0, 1 << 16));
        let mut next_module = 0x811c_9dc5;
        hash_nominal_key(&mut next_module, (0, 1, 0));

        assert_ne!(high_row, next_module);
    }
}
