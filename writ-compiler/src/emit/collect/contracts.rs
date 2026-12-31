//! Contract, impl, and extern component collection.

use rustc_hash::FxHashMap;
use writ_diagnostics::{Diagnostic, FileId};

use crate::ast::Ast;
use crate::ast::decl::{AstComponentMember, AstContractMember, AstFnParam, AstVisibility};
use crate::check::ir::{Equality, TypedExpr};
use crate::check::ty::TyInterner;
use crate::resolve::def_map::{DefId, DefMap, DefVis};
use crate::resolve::impls::{ImplBlock, ImplPlace, find_impl_block};

use crate::emit::metadata::{
    HookKind, MetadataToken, TableId, TypeDefKind, field_flags, method_flags,
};
use crate::emit::module_builder::{
    ContractDefHandle, ImplDefHandle, MethodDefHandle, ModuleBuilder, TypeDefHandle,
};

use super::encoding::{
    Names, ast_type_to_ty_simple, emit_fn_params, encode_fn_sig, encode_fn_sig_from_ast_sig,
    encode_op_sig, encode_type_from_ast, method_param_register_count, resolve_type_handle,
};
use super::lookup::{find_component_decl, find_contract_decl};

/// Resolve a contract owned by writ-runtime through this module's TypeRef table.
/// Cross-module ContractDef row numbers are not valid metadata tokens here.
fn runtime_contract_token(builder: &ModuleBuilder, name: &str) -> MetadataToken {
    let token = MetadataToken(builder.type_ref_token_by_name(name));
    assert!(
        !token.is_null(),
        "{name} TypeRef must be registered before contract collection"
    );
    token
}

pub(super) fn collect_contract(
    def_id: DefId,
    def_map: &DefMap,
    asts: &[(FileId, &Ast)],
    interner: &TyInterner,
    builder: &mut ModuleBuilder,
    _diags: &mut Vec<Diagnostic>,
) -> super::ContractDefHandle {
    let entry = def_map.get_entry(def_id);
    let names = Names {
        def_map,
        place: entry.place(),
    };

    let contract_handle = builder.add_contract_def(&entry.name, &entry.namespace, Some(def_id));

    if let Some(contract_decl) = find_contract_decl(asts, entry) {
        // ContractMethod for each method signature (slot assigned later by slots.rs).
        for member in &contract_decl.members {
            if let AstContractMember::FnSig(sig) = member {
                let sig_blob =
                    encode_fn_sig_from_ast_sig(sig, interner, &entry.generics, names, builder);
                builder.add_contract_method(contract_handle, &sig.name, sig_blob, 0);
            }
        }
        // An operator is called through its own contract, such as `Add`. It comes after
        // the methods, because it has no place in the impl of this contract.
        for member in &contract_decl.members {
            if let AstContractMember::OpSig(op_sig) = member {
                let sig_blob = encode_op_sig(op_sig, interner, &entry.generics, names, builder);
                let name = format!("operator_{}", op_sig.contract());
                builder.add_contract_method(contract_handle, &name, sig_blob, 0);
            }
        }

        // GenericParam for contract type params.
        for (i, g) in entry.generics.iter().enumerate() {
            builder.add_generic_param(TableId::ContractDef, contract_handle.0, i as u16, g);
        }
    }

    contract_handle
}

#[allow(clippy::too_many_arguments)] // impl collection requires full emit context (DefMap, builder, handles)
pub(super) fn collect_impl(
    impl_def_id: DefId,
    methods: &[(DefId, TypedExpr)],
    def_map: &DefMap,
    asts: &[(FileId, &Ast)],
    interner: &TyInterner,
    builder: &mut ModuleBuilder,
    typedef_handles: &FxHashMap<DefId, TypeDefHandle>,
    contractdef_handles: &FxHashMap<DefId, ContractDefHandle>,
    methoddef_handles: &mut FxHashMap<DefId, MethodDefHandle>,
    diags: &mut Vec<Diagnostic>,
) {
    let entry = def_map.get_entry(impl_def_id);
    let names = Names {
        def_map,
        place: entry.place(),
    };

    // Find matching AST impl decl.
    if let Some(ImplBlock {
        decl: impl_decl,
        place,
    }) = find_impl_block(asts, entry)
    {
        let impl_entry_generics = def_map.get_entry(impl_def_id).generics.clone();

        // Resolve target type.
        let target_def_id =
            ast_type_constructor_name(&impl_decl.target).and_then(|name| names.get(name));
        let target_type_handle = resolve_type_handle(&impl_decl.target, names, typedef_handles);
        let target_ty =
            ast_type_to_ty_simple(&impl_decl.target, &impl_entry_generics, names, interner).ok();

        // Resolve the contract constructor, independent of whether it has type
        // arguments. Generic applications such as `Iterable<T>` retain the
        // constructor name in `AstType::Generic`; the arguments do not change
        // which ContractDef owns the implementation.
        let contract_name = impl_decl
            .contract
            .as_ref()
            .and_then(ast_type_constructor_name);
        let contract_def_id = contract_name.and_then(|name| names.get(name));

        // Emit MethodDefs for each impl method under the target type's TypeDef.
        //
        // NOTE: check_decl.rs stores (impl_def_id, body) for every method — all methods share
        // the same DefId. Because of this, `method_entry.name` resolves to "impl#N" (the impl
        // block name), not the method name. We recover the correct method name by iterating the
        // AST impl_decl.members in the same order as the typed `methods` vec.
        let ast_fn_decls: Vec<&crate::ast::decl::AstFnDecl> = impl_decl
            .members
            .iter()
            .filter_map(|m| {
                if let crate::ast::decl::AstImplMember::Fn(f) = m {
                    Some(f)
                } else {
                    None
                }
            })
            .collect();

        let impl_is_pub = matches!(def_map.get_entry(impl_def_id).vis, DefVis::Pub);
        let mut owned_method_handles = Vec::new();

        for (method_idx, (_method_def_id, _body)) in builder.methods_in_order(impl_def_id, methods)
        {
            let fn_decl = match ast_fn_decls.get(method_idx) {
                Some(f) => f,
                None => continue,
            };

            let is_pub = impl_is_pub;
            let mut method_scope_generics = impl_entry_generics.clone();
            method_scope_generics
                .extend(fn_decl.generics.iter().map(|generic| generic.name.clone()));

            let (sig_blob, _) =
                encode_fn_sig(fn_decl, interner, &method_scope_generics, names, builder);

            let has_self = fn_decl
                .params
                .iter()
                .any(|p| matches!(p, AstFnParam::SelfParam { .. }));
            let is_mut_self = fn_decl
                .params
                .iter()
                .any(|p| matches!(p, AstFnParam::SelfParam { mutable: true, .. }));

            let flags = if place == ImplPlace::Hooks {
                let event = fn_decl
                    .name
                    .trim_start_matches("on_")
                    .trim_start_matches("On");
                let kind = HookKind::from_event_name(&event.to_lowercase());
                method_flags(false, false, true, kind)
            } else {
                method_flags(is_pub, !has_self, is_mut_self, HookKind::None)
            };

            // The signature and ParamDef rows exclude self, but MethodDef.param_count
            // describes the entry register layout and therefore includes it at r0.
            let param_count = method_param_register_count(fn_decl);

            // Use impl_def_id as the method's def_id so the body emitter can find it via
            // token_for_def. When there are multiple methods, each gets its own MethodDefHandle
            // but they share the impl_def_id key — the last one wins in def_token_map.
            // The body emitter accesses methods by their MethodDefHandle stored in
            // methoddef_handles, which IS indexed by method_idx uniqueness via handle.
            let method_handle = builder.add_methoddef(
                target_type_handle,
                &fn_decl.name,
                sig_blob,
                flags,
                Some(*_method_def_id),
                param_count,
            );
            owned_method_handles.push((method_handle, *_method_def_id));
            methoddef_handles.insert(*_method_def_id, method_handle);

            // ParamDef
            emit_fn_params(
                fn_decl,
                interner,
                &method_scope_generics,
                names,
                builder,
                method_handle,
            );

            // Populate fn_param_map: (name, Ty) list including self as first entry.
            // Self occupies r0 by convention (SelfRef always returns r0), so it must
            // appear first so the body emitter pre-allocates r0 for it.
            let mut fn_params: Vec<(String, crate::check::ty::Ty)> = Vec::new();
            if has_self {
                let self_ty =
                    ast_type_to_ty_simple(&impl_decl.target, &impl_entry_generics, names, interner)
                        .unwrap_or_else(|message| {
                            diags.push(
                                Diagnostic::error("E2002", message)
                                    .with_primary(
                                        entry.file_id,
                                        impl_decl.span,
                                        "failed to recover checked impl target type",
                                    )
                                    .build(),
                            );
                            crate::check::ty::Ty(5)
                        });
                fn_params.push(("self".to_string(), self_ty));
            }
            fn_params.extend(fn_decl.params.iter().filter_map(|p| {
                if let AstFnParam::Regular(p) = p {
                    let ty = ast_type_to_ty_simple(&p.ty, &method_scope_generics, names, interner)
                        .unwrap_or_else(|message| {
                            diags.push(
                                Diagnostic::error("E2002", message)
                                    .with_primary(
                                        entry.file_id,
                                        p.name_span,
                                        "failed to recover checked parameter type",
                                    )
                                    .build(),
                            );
                            crate::check::ty::Ty(5)
                        });
                    Some((p.name.clone(), ty))
                } else {
                    None
                }
            }));
            builder
                .fn_param_map
                .insert(*_method_def_id, fn_params.clone());
            // Also store by MethodDefHandle for unambiguous per-method lookup
            // (all impl methods share the same DefId — fn_param_map gets overwritten).
            builder
                .impl_method_param_map
                .insert(method_handle.0, fn_params);

            // GenericParam for method generics.
            for (ordinal, generic) in fn_decl.generics.iter().enumerate() {
                let param_index = builder.add_generic_param(
                    TableId::MethodDef,
                    method_handle.0,
                    (impl_entry_generics.len() + ordinal) as u16,
                    &generic.name,
                );
                for bound in &generic.bounds {
                    if let crate::ast::types::AstType::Named { name, .. } = bound
                        && let Some(contract_def_id) = names.get(name)
                    {
                        builder.add_generic_constraint(param_index, contract_def_id);
                    }
                }
            }
        }

        // The methods in the declaration of a type belong to it directly.
        if place != ImplPlace::Block {
            return;
        }

        // ImplDef row linking type to contract.
        let type_token = target_ty
            .filter(|ty| {
                matches!(
                    interner.full_kind(*ty),
                    crate::check::ty::TyKind::GenericInstance { .. }
                )
            })
            .map(|ty| super::intern_type_spec_for_ty(ty, interner, builder))
            .or_else(|| {
                target_type_handle.map(|h| MetadataToken::new(TableId::TypeDef, (h.0 + 1) as u32))
            })
            .or_else(|| target_def_id.and_then(|id| builder.token_for_def(id)))
            .unwrap_or(MetadataToken::NULL);
        // Resolve contract token:
        // - User-defined contracts: use ContractDefHandle from contractdef_handles (available
        //   before finalize since contracts are collected before impls in TypedDecl order).
        // - Cross-module contracts (e.g. Add, Eq from writ-runtime): fall back to token_for_def
        //   which resolves TypeRef tokens registered during module refs setup.
        // - Prelude contracts Iterable and Iterator have no user-module DefId, so resolve
        //   them through the TypeRefs registered for writ-runtime.
        let base_contract_token = contract_def_id
            .and_then(|id| {
                contractdef_handles
                    .get(&id)
                    .map(|h| MetadataToken::new(TableId::ContractDef, (h.0 + 1) as u32))
                    .or_else(|| builder.token_for_def(id))
            })
            .or_else(|| match contract_name {
                Some("Iterable") => Some(runtime_contract_token(builder, "Iterable")),
                Some("Iterator") => Some(runtime_contract_token(builder, "Iterator")),
                _ => None,
            })
            .unwrap_or(MetadataToken::NULL);
        let contract_ty = impl_decl.contract.as_ref().and_then(|contract| {
            ast_type_to_ty_simple(contract, &impl_entry_generics, names, interner).ok()
        });
        let contract_token = contract_ty
            .filter(|ty| {
                matches!(
                    interner.full_kind(*ty),
                    crate::check::ty::TyKind::GenericInstance { .. }
                )
            })
            .map(|ty| super::intern_type_spec_for_ty(ty, interner, builder))
            .unwrap_or(base_contract_token);

        // The explicit MethodDef owner is authoritative in format version 6;
        // finalize derives method_list from these links for compatibility tooling.
        let impl_handle = builder.add_impl_def(type_token, contract_token, 0, Some(impl_def_id));
        for (method_handle, method_def_id) in owned_method_handles {
            builder.set_method_impl_owner(method_handle, impl_handle);
            if !contract_token.is_null() {
                builder.register_impl_method_contract(method_def_id, contract_token);
            }
        }
    }
}

/// Return the definition-bearing constructor name for an AST type.
///
/// Impl contracts can be written as either a bare name (`Printable`) or a
/// generic application (`Iterable<T>`). Both forms resolve through the same
/// `DefMap` entry; only the latter carries specialization arguments.
fn ast_type_constructor_name(ty: &crate::ast::types::AstType) -> Option<&str> {
    match ty {
        crate::ast::types::AstType::Named { name, .. }
        | crate::ast::types::AstType::Generic { name, .. } => Some(name.as_str()),
        _ => None,
    }
}

// =============================================================================
// Reflectable auto-impl emission
// =============================================================================

/// Emit a synthetic Reflectable ImplDef + get_type() MethodDef for a user-defined type.
///
/// Called immediately after each collect_struct/class/entity/enum to satisfy COMP-03.
/// The MethodDef records the synthetic ImplDef as its authoritative owner.
/// The body (TYPEOF + RET) is emitted separately in emit_all_bodies.
///
/// Returns provisional handles for metadata tests and diagnostics.
pub(super) fn emit_reflectable_auto_impl(
    typedef_handle: TypeDefHandle,
    def_id: DefId,
    builder: &mut ModuleBuilder,
) -> (MethodDefHandle, ImplDefHandle) {
    // Encode sig blob for () -> Type.
    // Method sig format: u16 param_count (regular params, self not counted) + return type.
    // Type TypeRef is at 0-based index 1 (second add_type_ref call: Range=0, Type=1).
    // Encoding: [0x00, 0x00, 0x10, <token_bytes_le>]
    //   - 0x00, 0x00 = param_count = 0 (u16 LE)
    //   - 0x10 = named/reference type tag
    //   - MetadataToken::new(TypeRef, 2).0 in LE = TypeRef row 2 (1-based) for "Type"
    let type_typeref_token = builder.type_ref_token_by_name("Type");
    let mut sig_bytes: Vec<u8> = Vec::new();
    sig_bytes.extend_from_slice(&0u16.to_le_bytes()); // param_count = 0
    sig_bytes.push(0x10); // named/reference type tag
    sig_bytes.extend_from_slice(&type_typeref_token.to_le_bytes()); // TypeRef token
    let sig_blob = builder.blob_heap.intern(&sig_bytes);

    // MethodDef: pub, not static, not mut_self, no hook. The synthetic body
    // reserves r0 for self, so MethodDef.param_count is one even though the
    // signature contains no regular parameters and there are no ParamDef rows.
    let flags = method_flags(true, false, false, HookKind::None);
    let method_handle = builder.add_methoddef(
        Some(typedef_handle), // retained for type/name lookup during emission
        "get_type",
        sig_blob,
        flags,
        None, // no DefId — synthetic method
        1,    // r0 = self
    );

    // TypeDef token for the ImplDef.type_token field.
    let type_token = MetadataToken::new(TableId::TypeDef, (typedef_handle.0 + 1) as u32);

    // ImplDef: method_list is derived from the explicit MethodDef owner in finalize().
    let reflectable_contract = runtime_contract_token(builder, "Reflectable");
    let impl_handle = builder.add_impl_def(type_token, reflectable_contract, 0, None);
    builder.set_method_impl_owner(method_handle, impl_handle);

    // Store def_id for body emission (needed to look up the finalized TypeDef token for TYPEOF).
    // We piggyback the def_id by storing in the fn_param_map with an empty params list
    // so the body emitter can locate it. Actually, we just return def_id to the caller
    // via the reflectable_infos vec — no fn_param_map needed here.
    let _ = def_id; // used by caller

    (method_handle, impl_handle)
}

/// Emit the rows of the `==` that the compiler writes for a struct or an enum. Its body
/// follows with that of `get_type`.
pub(super) fn emit_written_equality_impl(
    handle: TypeDefHandle,
    def_id: DefId,
    interner: &TyInterner,
    builder: &mut ModuleBuilder,
) {
    let Some(Equality::Written {
        ty,
        contract,
        method,
        ..
    }) = builder.equality.get(&def_id).cloned()
    else {
        return;
    };
    let def_tokens = builder.def_token_map.clone();
    let token_for = |id| def_tokens.get(&id).copied().unwrap_or(MetadataToken::NULL);
    let signature =
        crate::emit::type_sig::encode_method_sig_for_fn_ty(method, interner, &token_for)
            .expect("the operator has a function type");
    let signature = builder.blob_heap.intern(&signature);
    let other = crate::emit::type_sig::encode_type_bytes(ty, interner, &token_for);
    let other = builder.blob_heap.intern(&other);

    let flags = method_flags(true, false, false, HookKind::None);
    // The two values are the parameters.
    let method = builder.add_methoddef(Some(handle), "eq", signature, flags, None, 2);
    builder.add_paramdef(method, "other", other, 0);
    let type_token = if interner.generic_args(ty).is_some() {
        super::intern_type_spec_for_ty(ty, interner, builder)
    } else {
        MetadataToken::new(TableId::TypeDef, (handle.0 + 1) as u32)
    };
    let contract = super::intern_type_spec_for_ty(contract, interner, builder);
    let implementation = builder.add_impl_def(type_token, contract, 0, None);
    builder.set_method_impl_owner(method, implementation);
}

pub(super) fn collect_extern_component(
    def_id: DefId,
    def_map: &DefMap,
    asts: &[(FileId, &Ast)],
    interner: &TyInterner,
    builder: &mut ModuleBuilder,
    typedef_handles: &mut FxHashMap<DefId, TypeDefHandle>,
    _diags: &mut Vec<Diagnostic>,
) {
    let entry = def_map.get_entry(def_id);
    let names = Names {
        def_map,
        place: entry.place(),
    };
    let is_pub = matches!(entry.vis, DefVis::Pub);

    let handle = builder.add_typedef(
        &entry.name,
        &entry.namespace,
        TypeDefKind::Component,
        if is_pub { 1 } else { 0 },
        Some(def_id),
    );
    typedef_handles.insert(def_id, handle);

    if let Some(comp_decl) = find_component_decl(asts, entry) {
        for member in &comp_decl.members {
            if let AstComponentMember::Field(f) = member {
                let is_field_pub = matches!(f.vis, Some(AstVisibility::Pub));
                let flags = field_flags(is_field_pub, f.default.is_some(), true, f.is_mutable);
                let type_blob =
                    encode_type_from_ast(&f.ty, interner, &entry.generics, names, builder);
                builder.add_fielddef(handle, &f.name, type_blob, flags);
            }
        }
    }
}
