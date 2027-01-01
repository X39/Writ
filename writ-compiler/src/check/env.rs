//! Type environment: stores materialized type signatures for all definitions.
//!
//! `TypeEnv` is built at the start of type checking by walking the `NameResolvedAst`
//! and the original ASTs. It provides O(1) lookup of function signatures, struct fields,
//! enum variants, impl associations, and more.
//!
//! Builder helpers live in `env_build.rs` (declared as `pub(crate) mod env_build` in
//! `check/mod.rs`). Public callers only need `TypeEnv`, `FnSig`, `resolve_ast_type`, etc.

use chumsky::span::SimpleSpan;
use rustc_hash::FxHashMap;

use crate::ast::Ast;
use crate::ast::expr::AstExpr;
use crate::resolve::def_map::{DefId, DefKind, DefMap};
use crate::resolve::impls::{ImplPlace, find_impl_block};
use crate::resolve::ir::NameResolvedAst;

use super::env_build;
use super::ty::{Ty, TyInterner};
use writ_diagnostics::{Diagnostic, FileId, code};

// Re-export the public resolve functions so callers who import from `check::env`
// continue to work without changes.
pub use super::env_build::{resolve_ast_type, resolve_ast_type_at};

/// Function signature.
#[derive(Debug, Clone)]
pub struct FnSig {
    pub name: String,
    pub params: Vec<(String, Ty)>,
    pub ret: Ty,
    pub generics: Vec<String>,
    /// If this is a method: Some(mutable) where mutable indicates `mut self`.
    pub self_param: Option<bool>,
    /// Contract bounds per generic param: bounds[i] = the contracts required for generics[i],
    /// with their type arguments.
    pub bounds: Vec<Vec<Ty>>,
    /// Spans of the generic param declarations, parallel to `bounds`.
    /// `bound_decl_spans[i]` is the span of `AstGenericParam[i]` — used
    /// for secondary labels in UnsatisfiedBound diagnostics.
    pub bound_decl_spans: Vec<SimpleSpan>,
    /// File in which this function is declared (for cross-file secondary labels).
    pub fn_file: FileId,
}

/// An enum variant signature.
#[derive(Debug, Clone)]
pub struct EnumVariantSig {
    pub name: String,
    /// A field without a name has an empty one.
    pub fields: Vec<(String, Ty)>,
    /// Whether the fields are written in braces.
    pub braces: bool,
}

/// An impl block entry.
#[derive(Debug, Clone)]
pub struct ImplEntry {
    pub impl_def_id: DefId,
    /// Number of generic parameters declared by the impl itself. Method-level
    /// generic ordinals begin immediately after this prefix.
    pub impl_generic_count: u32,
    /// The declared implementation target, including generic arguments.
    pub target_ty: Ty,
    pub contract_def_id: Option<DefId>,
    /// The implemented contract specialization, including generic arguments.
    pub contract_ty: Option<Ty>,
    pub methods: Vec<(String, FnSig)>,
}

/// A source or metadata field signature.
#[derive(Debug, Clone)]
pub struct FieldSig {
    pub name: String,
    pub ty: Ty,
    pub span: SimpleSpan,
    /// Whether writes are permitted after construction.
    pub is_mutable: bool,
    /// Whether construction may omit this field.
    pub has_default: bool,
    /// The default as written. A field of another module has none here: its default is a
    /// method there.
    pub default: Option<AstExpr>,
    /// Declaration context used when checking a source default. Defaults are
    /// not permitted to capture locals from a construction site.
    pub decl_file: FileId,
    pub decl_namespace: String,
    pub decl_generics: FxHashMap<String, u32>,
}

/// A component that an entity type declares with `use`.
#[derive(Debug, Clone)]
pub struct ComponentSig {
    pub name: String,
    /// `None` if there is no such component, which is an error elsewhere.
    pub def_id: Option<DefId>,
    /// The values that `use` gives, with the types of the fields that they are for still to
    /// be checked. Those of another module are methods there.
    pub values: Vec<(String, SimpleSpan, AstExpr)>,
}

/// The materialized type environment.
#[derive(Debug)]
pub struct TypeEnv {
    pub fn_sigs: FxHashMap<DefId, FnSig>,
    pub struct_fields: FxHashMap<DefId, Vec<FieldSig>>,
    pub entity_fields: FxHashMap<DefId, Vec<FieldSig>>,
    pub entity_components: FxHashMap<DefId, Vec<ComponentSig>>,
    pub enum_variants: FxHashMap<DefId, Vec<EnumVariantSig>>,
    pub contract_methods: FxHashMap<DefId, Vec<FnSig>>,
    /// The operators that a contract asks for. Their name is that of the contract in
    /// writ-runtime, such as `Add`.
    pub contract_operators: FxHashMap<DefId, Vec<FnSig>>,
    pub impl_index: FxHashMap<DefId, Vec<ImplEntry>>,
    pub const_types: FxHashMap<DefId, Ty>,
    pub global_types: FxHashMap<DefId, (Ty, bool)>,
    pub component_fields: FxHashMap<DefId, Vec<FieldSig>>,
    /// Deprecated item messages, keyed by DefId. Value is the user's message string,
    /// or empty string for bare `[Deprecated]` (no message). Only items with the
    /// `[Deprecated]` attribute have entries here.
    pub deprecated_items: FxHashMap<DefId, String>,
    /// [Conditional("name")] functions mapped to their condition string.
    /// Only populated for functions that carry a [Conditional] attribute.
    pub conditional_fns: FxHashMap<DefId, String>,
    /// Maps conditional fn DefId -> fallback fn DefId (same name, same sig, no [Conditional]).
    /// Populated during the fallback verification pass. Empty when no conditions are used.
    pub fallback_for_conditional: FxHashMap<DefId, DefId>,
    /// Prelude enum variant names keyed by type name. Populated at build time
    /// so that LSP completions can look up Option/Result variants without hardcoding.
    pub prelude_enum_variants: FxHashMap<String, Vec<String>>,
}

impl TypeEnv {
    /// Build the type environment from the resolved AST and original ASTs.
    pub fn build(
        resolved: &NameResolvedAst,
        asts: &[(FileId, &Ast)],
        interner: &mut TyInterner,
    ) -> (TypeEnv, Vec<Diagnostic>) {
        let diags = Vec::new();
        let mut env = TypeEnv {
            fn_sigs: FxHashMap::default(),
            struct_fields: FxHashMap::default(),
            entity_fields: FxHashMap::default(),
            entity_components: FxHashMap::default(),
            enum_variants: FxHashMap::default(),
            contract_methods: FxHashMap::default(),
            contract_operators: FxHashMap::default(),
            impl_index: FxHashMap::default(),
            const_types: FxHashMap::default(),
            global_types: FxHashMap::default(),
            component_fields: FxHashMap::default(),
            deprecated_items: FxHashMap::default(),
            conditional_fns: FxHashMap::default(),
            fallback_for_conditional: FxHashMap::default(),
            prelude_enum_variants: {
                let mut m = FxHashMap::default();
                m.insert(
                    "Option".to_string(),
                    vec!["Some".to_string(), "None".to_string()],
                );
                m.insert(
                    "Result".to_string(),
                    vec!["Ok".to_string(), "Err".to_string()],
                );
                m
            },
        };

        // Walk each resolved decl and find matching AST decls
        for decl in &resolved.decls {
            let def_id = env_build::decl_def_id(decl);
            let entry = resolved.def_map.get_entry(def_id);

            match &entry.kind {
                DefKind::Fn => {
                    if let Some(fn_decl) = env_build::find_fn_decl(asts, entry) {
                        let sig =
                            env_build::build_fn_sig(fn_decl, entry, &resolved.def_map, interner);
                        env.fn_sigs.insert(def_id, sig);
                    }
                }
                DefKind::Struct => {
                    if let Some(struct_decl) = env_build::find_struct_decl(asts, entry) {
                        let fields = env_build::build_struct_fields(
                            &struct_decl.members,
                            entry,
                            &resolved.def_map,
                            interner,
                        );
                        env.struct_fields.insert(def_id, fields);
                    }
                }
                DefKind::Class => {
                    if let Some(class_decl) = env_build::find_class_decl(asts, entry) {
                        let fields = env_build::build_struct_fields(
                            &class_decl.members,
                            entry,
                            &resolved.def_map,
                            interner,
                        );
                        env.struct_fields.insert(def_id, fields);
                    }
                }
                DefKind::Entity => {
                    if let Some(entity_decl) = env_build::find_entity_decl(asts, entry) {
                        let fields = env_build::build_entity_fields(
                            &entity_decl.properties,
                            entry,
                            &resolved.def_map,
                            interner,
                        );
                        env.entity_fields.insert(def_id, fields);

                        let slots = entity_decl.component_slots.iter();
                        let components = slots.map(|slot| ComponentSig {
                            name: slot.component.clone(),
                            def_id: resolved.def_map.find(&slot.component, entry.place()),
                            values: slot.overrides.clone(),
                        });
                        let components = components.collect();
                        env.entity_components.insert(def_id, components);
                    }
                }
                DefKind::Enum => {
                    if let Some(enum_decl) = env_build::find_enum_decl(asts, entry) {
                        let variants = env_build::build_enum_variants(
                            enum_decl,
                            entry,
                            &resolved.def_map,
                            interner,
                        );
                        env.enum_variants.insert(def_id, variants);
                    }
                }
                DefKind::Contract => {
                    if let Some(contract_decl) = env_build::find_contract_decl(asts, entry) {
                        let methods = env_build::build_contract_methods(
                            contract_decl,
                            entry,
                            &resolved.def_map,
                            interner,
                        );
                        env.contract_methods.insert(def_id, methods);
                        let operators = env_build::build_contract_operators(
                            contract_decl,
                            entry,
                            &resolved.def_map,
                            interner,
                        );
                        env.contract_operators.insert(def_id, operators);
                    }
                }
                DefKind::Impl => {
                    // Nobody can call hooks, so they are not listed.
                    if let Some(block) = find_impl_block(asts, entry)
                        && block.place != ImplPlace::Hooks
                    {
                        env_build::build_impl_entry(
                            def_id,
                            &block.decl,
                            entry,
                            &resolved.def_map,
                            interner,
                            &mut env,
                        );
                    }
                }
                DefKind::Component | DefKind::ExternComponent => {
                    if let Some(comp_decl) = env_build::find_component_decl(asts, entry) {
                        let fields = env_build::build_component_fields(
                            &comp_decl.members,
                            entry,
                            &resolved.def_map,
                            interner,
                        );
                        env.component_fields.insert(def_id, fields);
                    }
                }
                DefKind::ExternFn => {
                    if let Some(fn_sig) = env_build::find_extern_fn_sig(asts, entry) {
                        let sig = env_build::build_fn_sig_from_ast_sig(
                            fn_sig,
                            entry,
                            &resolved.def_map,
                            interner,
                        );
                        env.fn_sigs.insert(def_id, sig);
                    }
                }
                DefKind::Const => {
                    if let Some(const_decl) = env_build::find_const_decl(asts, entry) {
                        let generic_map = FxHashMap::default();
                        let ty = env_build::resolve_ast_type_at(
                            &const_decl.ty,
                            &resolved.def_map,
                            interner,
                            &generic_map,
                            entry.place(),
                        );
                        env.const_types.insert(def_id, ty);
                    }
                }
                DefKind::Global => {
                    if let Some(global_decl) = env_build::find_global_decl(asts, entry) {
                        let generic_map = FxHashMap::default();
                        let ty = env_build::resolve_ast_type_at(
                            &global_decl.ty,
                            &resolved.def_map,
                            interner,
                            &generic_map,
                            entry.place(),
                        );
                        env.global_types.insert(def_id, (ty, true));
                    }
                }
                DefKind::AttributeDef => {
                    // No type-env entries needed for attribute declarations in this phase.
                    // Plan 02 will add parameter type tracking here.
                }
            }
        }

        // Second pass: populate deprecated_items from [Deprecated] attributes.
        // Runs after the main declaration pass so all DefIds are already registered.
        for decl in &resolved.decls {
            let def_id = env_build::decl_def_id(decl);
            let entry = resolved.def_map.get_entry(def_id);
            let attrs = env_build::find_attrs_for_entry(asts, entry);
            if let Some(msg) = env_build::extract_deprecated_msg(&attrs) {
                env.deprecated_items.insert(def_id, msg);
            }
        }

        // Third pass: populate conditional_fns from [Conditional] attributes.
        // Parallel to the deprecated_items pass above.
        for decl in &resolved.decls {
            let def_id = env_build::decl_def_id(decl);
            let entry = resolved.def_map.get_entry(def_id);
            if !matches!(entry.kind, DefKind::Fn) {
                continue;
            }
            let attrs = env_build::find_attrs_for_entry(asts, entry);
            if let Some(cond_name) = env_build::extract_conditional_name(&attrs) {
                env.conditional_fns.insert(def_id, cond_name);
            }
        }

        // Fourth pass: fallback verification for [Conditional] functions.
        // For each conditional fn, find a non-conditional overload with the same signature.
        // If none found, emit E0009. If found, record in fallback_for_conditional.
        let mut diags = diags;
        {
            // Collect (cond_def_id, cond_name, entry_name, entry_file_id, entry_name_span, sig)
            // We collect first to avoid borrow conflicts.
            let conditional_entries: Vec<(
                DefId,
                String,
                String,
                FileId,
                chumsky::span::SimpleSpan,
            )> = env
                .conditional_fns
                .iter()
                .map(|(&def_id, cond_name)| {
                    let entry = resolved.def_map.get_entry(def_id);
                    (
                        def_id,
                        cond_name.clone(),
                        entry.name.clone(),
                        entry.file_id,
                        entry.name_span,
                    )
                })
                .collect();

            for (cond_def_id, cond_name, entry_name, entry_file_id, entry_name_span) in
                conditional_entries
            {
                let all_overloads = resolved.def_map.overloads(cond_def_id);

                // Get the conditional fn's signature.
                let cond_sig = match env.fn_sigs.get(&cond_def_id) {
                    Some(s) => s.clone(),
                    None => continue, // no sig means parse error; skip
                };

                // Find a non-conditional overload with matching signature.
                let fallback = all_overloads.iter().copied().find(|&other_id| {
                    if other_id == cond_def_id {
                        return false; // skip self
                    }
                    if env.conditional_fns.contains_key(&other_id) {
                        return false; // skip other conditional fns
                    }
                    // Check signature: same param count, types, return type, generic count.
                    match env.fn_sigs.get(&other_id) {
                        Some(other_sig) => {
                            other_sig.params.len() == cond_sig.params.len()
                                && other_sig.ret == cond_sig.ret
                                && other_sig.generics.len() == cond_sig.generics.len()
                                && other_sig
                                    .params
                                    .iter()
                                    .zip(cond_sig.params.iter())
                                    .all(|((_, t1), (_, t2))| t1 == t2)
                        }
                        None => false,
                    }
                });

                match fallback {
                    Some(fallback_id) => {
                        env.fallback_for_conditional
                            .insert(cond_def_id, fallback_id);
                    }
                    None => {
                        diags.push(
                            Diagnostic::error(
                                code::E0009,
                                format!(
                                    "[Conditional(\"{cond_name}\")] function '{entry_name}' has no matching non-conditional fallback"
                                ),
                            )
                            .with_primary(entry_file_id, entry_name_span, "conditional function defined here")
                            .build(),
                        );
                    }
                }
            }
        }

        diags.extend(env.validate_duplicate_parameter_signatures(resolved, asts, interner));

        // Inject synthetic FnSig entries for log-level builtins (log::trace .. log::error).
        // These are injected by inject_log_namespace in the resolver — no AST entry exists,
        // so we construct the FnSig directly: (msg: string) -> void.
        let string_ty = interner.string_ty();
        let void_ty = interner.void();
        for &level in crate::resolve::prelude::LOG_NAMESPACE_LEVELS {
            let fqn = format!("log::{}", level);
            if let Some(def_id) = resolved.def_map.get(&fqn) {
                let sig = FnSig {
                    name: fqn,
                    params: vec![("msg".to_string(), string_ty)],
                    ret: void_ty,
                    generics: vec![],
                    self_param: None,
                    bounds: vec![],
                    bound_decl_spans: vec![],
                    fn_file: FileId(u32::MAX),
                };
                env.fn_sigs.insert(def_id, sig);
            }
        }

        // Inject synthetic FnSig entries for dialogue builtins (say, say_localized, choice).
        // These are injected by inject_dialogue_namespace in the resolver — no AST entry exists.
        let int_ty = interner.int();
        let entity_ty = interner.any_entity();
        let selected_ty = interner.option(int_ty);
        let choice_kind = resolved.def_map.get("writ::ChoiceKind");
        let choice_kind = choice_kind.expect("writ-runtime has the contract ChoiceKind");
        let choice_kind = interner.contract(choice_kind);

        #[allow(clippy::type_complexity)] // dialogue signature table is a static data literal
        let dialogue_sigs: &[(&str, Vec<(&str, Ty)>, Ty)] = &[
            (
                "say",
                vec![("speaker", entity_ty), ("text", string_ty)],
                void_ty,
            ),
            (
                "say_localized",
                vec![
                    ("speaker", entity_ty),
                    ("key", string_ty),
                    ("fallback", string_ty),
                ],
                void_ty,
            ),
            ("choice", vec![("kind", choice_kind)], selected_ty),
        ];

        for (name, params, ret) in dialogue_sigs {
            if let Some(def_id) = resolved.def_map.get(name) {
                // Only inject for synthetic entries (FileId::MAX sentinel).
                // User-declared `extern fn say(...)` gets its sig from the AST.
                let entry = resolved.def_map.get_entry(def_id);
                if entry.file_id != FileId(u32::MAX) {
                    continue;
                }
                let sig = FnSig {
                    name: name.to_string(),
                    params: params.iter().map(|(n, t)| (n.to_string(), *t)).collect(),
                    ret: *ret,
                    generics: vec![],
                    self_param: None,
                    bounds: vec![],
                    bound_decl_spans: vec![],
                    fn_file: FileId(u32::MAX),
                };
                env.fn_sigs.insert(def_id, sig);
            }
        }

        // Validate that all contract impl blocks implement all required methods.
        let impl_errors = env.validate_contract_impls(&resolved.def_map);
        for err in impl_errors {
            diags.push(err.into());
        }

        (env, diags)
    }

    fn validate_duplicate_parameter_signatures(
        &self,
        resolved: &NameResolvedAst,
        asts: &[(FileId, &Ast)],
        interner: &TyInterner,
    ) -> Vec<Diagnostic> {
        let mut diagnostics = Vec::new();

        for overloads in resolved.def_map.fn_overloads.values() {
            for right_index in 1..overloads.len() {
                let right_id = overloads[right_index];
                if self.conditional_fns.contains_key(&right_id) {
                    continue;
                }
                let Some(right) = self.fn_sigs.get(&right_id) else {
                    continue;
                };
                let duplicate = overloads[..right_index].iter().copied().find(|left_id| {
                    !self.conditional_fns.contains_key(left_id)
                        && self
                            .fn_sigs
                            .get(left_id)
                            .is_some_and(|left| same_parameter_signature(left, right, interner))
                });
                if let Some(left_id) = duplicate {
                    let left_entry = resolved.def_map.get_entry(left_id);
                    let right_entry = resolved.def_map.get_entry(right_id);
                    diagnostics.push(duplicate_overload_diagnostic(
                        &right_entry.name,
                        left_entry.file_id,
                        left_entry.name_span,
                        right_entry.file_id,
                        right_entry.name_span,
                    ));
                }
            }
        }

        for impl_entries in self.impl_index.values() {
            for implementation in impl_entries {
                let impl_entry = resolved.def_map.get_entry(implementation.impl_def_id);
                let Some(block) = find_impl_block(asts, impl_entry) else {
                    continue;
                };
                let declarations: Vec<_> = block
                    .decl
                    .members
                    .iter()
                    .filter_map(|member| match member {
                        crate::ast::decl::AstImplMember::Fn(function) => Some(function),
                        _ => None,
                    })
                    .collect();
                for right_index in 1..implementation.methods.len() {
                    let (right_name, right) = &implementation.methods[right_index];
                    let duplicate = implementation.methods[..right_index].iter().position(
                        |(left_name, left)| {
                            left_name == right_name
                                && same_parameter_signature(left, right, interner)
                        },
                    );
                    if let Some(left_index) = duplicate
                        && let (Some(left_decl), Some(right_decl)) =
                            (declarations.get(left_index), declarations.get(right_index))
                    {
                        diagnostics.push(duplicate_overload_diagnostic(
                            right_name,
                            impl_entry.file_id,
                            left_decl.name_span,
                            impl_entry.file_id,
                            right_decl.name_span,
                        ));
                    }
                }
            }
        }

        for decl in &resolved.decls {
            let crate::resolve::ir::ResolvedDecl::Contract { def_id } = decl else {
                continue;
            };
            let Some(methods) = self.contract_methods.get(def_id) else {
                continue;
            };
            let entry = resolved.def_map.get_entry(*def_id);
            let Some(contract_decl) = env_build::find_contract_decl(asts, entry) else {
                continue;
            };
            let declarations: Vec<_> = contract_decl
                .members
                .iter()
                .filter_map(|member| match member {
                    crate::ast::decl::AstContractMember::FnSig(signature) => Some(signature),
                    _ => None,
                })
                .collect();
            for right_index in 1..methods.len() {
                let right = &methods[right_index];
                let duplicate = methods[..right_index].iter().position(|left| {
                    left.name == right.name && same_parameter_signature(left, right, interner)
                });
                if let Some(left_index) = duplicate
                    && let (Some(left_decl), Some(right_decl)) =
                        (declarations.get(left_index), declarations.get(right_index))
                {
                    diagnostics.push(duplicate_overload_diagnostic(
                        &right.name,
                        entry.file_id,
                        left_decl.name_span,
                        entry.file_id,
                        right_decl.name_span,
                    ));
                }
            }
        }

        diagnostics
    }

    /// The impls that have their methods in another order than their contract. A method is
    /// called by its place in the contract.
    pub fn method_order(&self) -> FxHashMap<DefId, Vec<usize>> {
        let mut orders = FxHashMap::default();
        for implementation in self.impl_index.values().flatten() {
            let contract = implementation.contract_def_id;
            let Some(wanted) = contract.and_then(|id| self.contract_methods.get(&id)) else {
                continue;
            };
            let place = |at: &usize| {
                let (name, _) = &implementation.methods[*at];
                let place = wanted.iter().position(|method| method.name == *name);
                place.unwrap_or(wanted.len())
            };
            let mut order: Vec<usize> = (0..implementation.methods.len()).collect();
            order.sort_by_key(place);
            if !order.is_sorted() {
                orders.insert(implementation.impl_def_id, order);
            }
        }
        orders
    }

    /// Check every `impl Contract for Type` block for completeness.
    ///
    /// For each impl that has a `contract_def_id`, look up the contract's required
    /// method names and compare against the methods actually present in the impl.
    /// Returns a list of `TypeError::IncompleteContractImpl` for each missing method set.
    pub fn validate_contract_impls(&self, def_map: &DefMap) -> Vec<super::error::TypeError> {
        let mut errors = Vec::new();

        for (target_def_id, impl_entries) in &self.impl_index {
            for impl_entry in impl_entries {
                let contract_def_id = match impl_entry.contract_def_id {
                    Some(id) => id,
                    None => continue, // plain `impl Type {}` blocks have no contract to check
                };

                // Get required methods from the contract definition.
                let required_methods = match self.contract_methods.get(&contract_def_id) {
                    Some(methods) => methods,
                    None => continue, // contract not found in env (parse/resolve error path)
                };

                // Collect method names provided by this impl block.
                let provided: std::collections::HashSet<&str> = impl_entry
                    .methods
                    .iter()
                    .map(|(name, _)| name.as_str())
                    .collect();

                // Find missing method names.
                let mut missing: Vec<String> = required_methods
                    .iter()
                    .filter(|req| !provided.contains(req.name.as_str()))
                    .map(|req| req.name.clone())
                    .collect();

                // Lowering gives each operator an impl of its own.
                let operators = self.contract_operators.get(&contract_def_id);
                for operator in operators.into_iter().flatten() {
                    let wanted = def_map.get(&format!("writ::{}", operator.name));
                    if !impl_entries.iter().any(|one| one.contract_def_id == wanted) {
                        missing.push(format!("the operator of `{}`", operator.name));
                    }
                }

                if missing.is_empty() {
                    continue;
                }

                // Resolve human-readable names from DefMap.
                let impl_entry_entry = def_map.get_entry(impl_entry.impl_def_id);
                let contract_entry = def_map.get_entry(contract_def_id);

                // The target type name comes from the impl_index key (target_def_id),
                // NOT from the impl block's DefEntry (which has a synthetic name "impl#N").
                let ty_name = def_map.get_entry(*target_def_id).name.clone();
                let contract_name = contract_entry.name.clone();

                errors.push(super::error::TypeError::IncompleteContractImpl {
                    ty_name,
                    contract_name,
                    missing_methods: missing,
                    span: impl_entry_entry.span,
                    file: impl_entry_entry.file_id,
                });
            }
        }

        errors
    }
}

fn same_parameter_signature(left: &FnSig, right: &FnSig, interner: &TyInterner) -> bool {
    left.params.len() == right.params.len()
        && left
            .params
            .iter()
            .zip(&right.params)
            .all(|((_, left_ty), (_, right_ty))| {
                super::infer::types_equal_strict(*left_ty, *right_ty, interner)
            })
}

fn duplicate_overload_diagnostic(
    name: &str,
    first_file: FileId,
    first_span: SimpleSpan,
    second_file: FileId,
    second_span: SimpleSpan,
) -> Diagnostic {
    Diagnostic::error(
        code::E0001,
        format!(
            "duplicate overload `{}` has an identical parameter signature",
            name
        ),
    )
    .with_primary(second_file, second_span, "duplicate parameter signature")
    .with_secondary(first_file, first_span, "first declared here")
    .build()
}

/// Local variable environment with scoped lookup.
#[derive(Debug, Clone)]
pub struct LocalEnv {
    scopes: Vec<Vec<(String, Ty, Mutability, SimpleSpan)>>,
}

/// Mutability of a binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mutability {
    Immutable,
    Mutable,
}

impl Default for LocalEnv {
    fn default() -> Self {
        Self::new()
    }
}

impl LocalEnv {
    pub fn new() -> Self {
        Self {
            scopes: vec![Vec::new()],
        }
    }

    pub fn push_scope(&mut self) {
        self.scopes.push(Vec::new());
    }

    pub fn pop_scope(&mut self) {
        self.scopes.pop();
    }

    pub fn define(&mut self, name: String, ty: Ty, mutability: Mutability, span: SimpleSpan) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.push((name, ty, mutability, span));
        }
    }

    /// The place of the next definition. Places grow, so everything that is defined later
    /// and still visible has a greater one.
    pub fn next_place(&self) -> (usize, usize) {
        let scope = self.scopes.last();
        (self.scopes.len(), scope.map_or(0, Vec::len))
    }

    /// The place of the definition that `lookup` finds.
    pub fn place_of(&self, name: &str) -> Option<(usize, usize)> {
        let mut scopes = self.scopes.iter().enumerate().rev();
        scopes.find_map(|(depth, scope)| {
            let at = scope.iter().rposition(|(own, ..)| own == name)?;
            Some((depth + 1, at))
        })
    }

    pub fn lookup(&self, name: &str) -> Option<(Ty, Mutability, SimpleSpan)> {
        for scope in self.scopes.iter().rev() {
            for (n, ty, m, sp) in scope.iter().rev() {
                if n == name {
                    return Some((*ty, *m, *sp));
                }
            }
        }
        None
    }
}
