//! What `==` means for each type with a name.

use rustc_hash::FxHashMap;

use super::env::TypeEnv;
use super::ir::Equality;
use super::ty::{Ty, TyInterner, TyKind};
use crate::resolve::def_map::{DefId, DefKind, DefMap};

/// Find the meaning of `==` for every struct, enum, class, entity and component.
pub(super) fn of_all_types(
    def_map: &DefMap,
    type_env: &TypeEnv,
    interner: &mut TyInterner,
) -> FxHashMap<DefId, Equality> {
    let Some(eq) = def_map.get("writ::Eq") else {
        return FxHashMap::default();
    };
    let mut found = FxHashMap::default();
    for (def_id, entry) in def_map.arena.iter() {
        let base = match entry.kind {
            DefKind::Struct => TyKind::Struct(def_id),
            DefKind::Enum => TyKind::Enum(def_id),
            DefKind::Class | DefKind::Entity => {
                let equality = match declares_equality(type_env, interner, def_id, eq) {
                    true => Equality::Own,
                    false => Equality::Reference,
                };
                found.insert(def_id, equality);
                continue;
            }
            DefKind::Component | DefKind::ExternComponent => {
                found.insert(def_id, Equality::Reference);
                continue;
            }
            _ => continue,
        };
        if declares_equality(type_env, interner, def_id, eq) {
            found.insert(def_id, Equality::Own);
            continue;
        }
        let base = interner.intern(base);
        let ty = if entry.generics.is_empty() {
            base
        } else {
            let params = 0..entry.generics.len() as u32;
            let args = params
                .map(|at| interner.intern(TyKind::GenericParam(at)))
                .collect();
            let (namespace, name) = (entry.namespace.clone(), entry.name.clone());
            interner.generic_instance(base, namespace, name, args)
        };
        let contract = interner.contract(eq);
        let contract =
            interner.generic_instance(contract, "writ".to_string(), "Eq".to_string(), vec![ty]);
        let bool_ty = interner.bool_ty();
        let variants = type_env.enum_variants.get(&def_id).into_iter().flatten();
        let written = Equality::Written {
            ty,
            contract,
            method: interner.func(vec![ty], bool_ty),
            variants: variants
                .map(|variant| variant.fields.iter().map(|(_, ty)| *ty).collect())
                .collect(),
        };
        found.insert(def_id, written);
    }
    found
}

/// Whether a type declares `operator ==` for itself, whatever its type parameters are.
fn declares_equality(type_env: &TypeEnv, interner: &TyInterner, def_id: DefId, eq: DefId) -> bool {
    let is_open = |ty: Ty| match interner.generic_args(ty) {
        Some(args) => args
            .iter()
            .all(|arg| matches!(interner.kind(*arg), TyKind::GenericParam(_))),
        None => true,
    };
    let implementations = type_env.impl_index.get(&def_id).into_iter().flatten();
    implementations
        .filter(|one| one.contract_def_id == Some(eq))
        .any(|one| {
            let other = one.contract_ty.and_then(|ty| interner.generic_args(ty));
            other == Some(&[one.target_ty]) && is_open(one.target_ty)
        })
}
