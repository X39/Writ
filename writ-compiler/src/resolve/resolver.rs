//! Pass 2: Body resolver.
//!
//! Walks every declaration body in the AST, resolving all identifier and type
//! references against the DefMap populated by Pass 1.
//!
//! ## SPLIT-11 review (Phase 63)
//!
//! Reviewed for split opportunities at 849 lines. Conclusion: no split.
//! The file contains Pass 2 of name resolution: `collect_imports`, `resolve_bodies`,
//! `resolve_decl_list` (413 lines — a match on all AstDecl variants), `resolve_ast_type`,
//! and small helpers. `resolve_decl_list` is the core algorithm — extracting individual
//! variant handlers (30-50 lines each) into separate files would fragment the resolver's
//! control flow without clarity gain. The file is under 2x the 500-line target.

use chumsky::span::SimpleSpan;
use writ_diagnostics::{Diagnostic, FileId};

use crate::ast::Ast;
use crate::ast::decl::{
    AstComponentMember, AstContractMember, AstDecl, AstExternDecl, AstFnParam, AstImplDecl,
    AstImplMember, AstNamespaceDecl, AstStructMember,
};
use crate::ast::types::AstType;
use crate::resolve::def_map::{DefEntry, DefId, DefKind, DefMap, Import, Place, full_name};
use crate::resolve::error::ResolutionError;
use crate::resolve::impls::{hooks_of_class, hooks_of_entity};
use crate::resolve::ir::{ResolvedDecl, ResolvedType};
use crate::resolve::prelude;
use crate::resolve::scope::{LookupResult, ScopeChain};
use crate::resolve::{suggest, type_arguments};

/// Resolve all bodies across all files, producing resolved declarations.
pub fn resolve_bodies(
    asts: &[(FileId, &Ast)],
    file_paths: &[(FileId, &str)],
    def_map: &DefMap,
) -> (Vec<ResolvedDecl>, Vec<Diagnostic>) {
    let mut all_decls = Vec::new();
    let mut all_diags = Vec::new();

    // Build file path lookup for namespace detection
    let _path_map: std::collections::HashMap<FileId, &str> = file_paths.iter().copied().collect();

    for &(file_id, ast) in asts {
        // Determine current namespace from declarative namespace in this file
        let current_ns = detect_file_namespace(ast);

        let mut scope = ScopeChain::new(def_map, file_id, current_ns);

        // Resolve all declarations
        resolve_decl_list(&ast.items, &mut scope, &mut all_decls, &mut all_diags);

        // Emit unused import warnings
        scope.emit_unused_import_warnings(&mut all_diags);
    }

    (all_decls, all_diags)
}

/// Detect the file-level namespace from declarative namespace declarations.
fn detect_file_namespace(ast: &Ast) -> String {
    for item in &ast.items {
        if let AstDecl::Namespace(AstNamespaceDecl::Declarative { path, .. }) = item {
            return path.join("::");
        }
    }
    String::new()
}

/// Collect the `using` declarations of all files into the `DefMap`, which must have the
/// definitions already.
pub fn collect_imports(asts: &[(FileId, &Ast)], def_map: &mut DefMap) -> Vec<Diagnostic> {
    let mut diags = Vec::new();
    for &(file, ast) in asts {
        let namespace = detect_file_namespace(ast);
        collect_imports_of(&ast.items, file, &namespace, asts, def_map, &mut diags);
    }
    diags
}

fn collect_imports_of(
    items: &[AstDecl],
    file: FileId,
    namespace: &str,
    asts: &[(FileId, &Ast)],
    def_map: &mut DefMap,
    diags: &mut Vec<Diagnostic>,
) {
    for item in items {
        let using = match item {
            AstDecl::Using(using) => using,
            AstDecl::Namespace(AstNamespaceDecl::Block { path, items, .. }) => {
                let inner = full_name(namespace, &path.join("::"));
                collect_imports_of(items, file, &inner, asts, def_map, diags);
                continue;
            }
            _ => continue,
        };
        let span = using.span;
        let add = |def_map: &mut DefMap, alias, target, is_variant| {
            def_map.imports.push(Import {
                file,
                namespace: namespace.to_string(),
                alias,
                target,
                is_variant,
                span,
            });
        };

        if let [path @ .., last] = &using.path[..]
            && last == "*"
        {
            let name = path.join("::");
            // The variants of these are always in scope.
            if prelude::PRELUDE_TYPE_NAMES.contains(&name.as_str()) {
                continue;
            }
            let found = def_map.find(&name, Place { file, namespace });
            let entry = found.map(|def_id| def_map.get_entry(def_id).clone());
            let Some(entry) = entry.filter(|entry| entry.kind == DefKind::Enum) else {
                let what = if found.is_some() {
                    " (not an enum)"
                } else {
                    ""
                };
                diags.push(unresolved(
                    format!("{name}{what}"),
                    file,
                    namespace,
                    span,
                    def_map,
                ));
                continue;
            };
            let of_library = found.and_then(|def_id| def_map.library_variants.get(&def_id));
            let variants = of_library.cloned();
            for variant in variants.unwrap_or_else(|| variants_of(asts, &entry)) {
                let same = |one: &Import| {
                    let here = one.file == file && one.namespace == namespace;
                    here && one.is_variant && one.alias.as_ref() == Some(&variant)
                };
                if def_map.imports.iter().any(same) {
                    diags.push(
                        ResolutionError::AmbiguousName {
                            name: variant.clone(),
                            file,
                            span,
                            candidates: Vec::new(),
                        }
                        .into(),
                    );
                }
                let target = format!("{}::{variant}", entry.full_name());
                add(def_map, Some(variant), target, true);
            }
            continue;
        }

        let target = using.path.join("::");
        if def_map.declared(&target, file).is_some() {
            let alias = using.alias.clone().or_else(|| using.path.last().cloned());
            add(def_map, alias, target, false);
        } else if is_namespace(def_map, &target) {
            add(def_map, using.alias.clone(), target, false);
        } else if using.path.len() == 1 {
            let name = target;
            diags.push(ResolutionError::UnresolvedNamespace { name, file, span }.into());
        } else {
            diags.push(unresolved(target, file, namespace, span, def_map));
        }
    }
}

fn unresolved(
    name: String,
    file: FileId,
    namespace: &str,
    span: SimpleSpan,
    def_map: &DefMap,
) -> Diagnostic {
    let scope = ScopeChain::new(def_map, file, namespace.to_string());
    let suggestion = get_suggestion(&name, &scope);
    ResolutionError::UnresolvedName {
        name,
        file,
        span,
        suggestion,
    }
    .into()
}

fn is_namespace(def_map: &DefMap, name: &str) -> bool {
    def_map.arena.iter().any(|(_, entry)| {
        let rest = entry.namespace.strip_prefix(name);
        rest.is_some_and(|rest| rest.is_empty() || rest.starts_with("::"))
    })
}

/// The names of the variants of an enum of the source.
fn variants_of(asts: &[(FileId, &Ast)], entry: &DefEntry) -> Vec<String> {
    let in_file = asts.iter().filter(|(file, _)| *file == entry.file_id);
    let found = in_file
        .flat_map(|(_, ast)| ast.decls())
        .find_map(|decl| match decl {
            AstDecl::Enum(one) if one.name_span == entry.name_span => Some(one),
            _ => None,
        });
    let variants = found.map_or(&[][..], |one| &one.variants);
    variants.iter().map(|one| one.name.clone()).collect()
}

/// Report each name that was there before.
fn reject_repeated<'a>(
    names: impl Iterator<Item = (&'a String, SimpleSpan)>,
    file: FileId,
    diags: &mut Vec<Diagnostic>,
) {
    let mut seen: Vec<(&String, SimpleSpan)> = Vec::new();
    for (name, span) in names {
        if let Some((_, first_span)) = seen.iter().find(|(other, _)| *other == name) {
            diags.push(
                ResolutionError::DuplicateDefinition {
                    name: name.clone(),
                    first_file: file,
                    first_span: *first_span,
                    second_file: file,
                    second_span: span,
                }
                .into(),
            );
        }
        seen.push((name, span));
    }
}

/// Resolve a list of declarations.
fn resolve_decl_list(
    items: &[AstDecl],
    scope: &mut ScopeChain<'_>,
    decls: &mut Vec<ResolvedDecl>,
    diags: &mut Vec<Diagnostic>,
) {
    for item in items {
        match item {
            AstDecl::Namespace(AstNamespaceDecl::Block { path, items, .. }) => {
                let saved_ns = scope.current_ns.clone();
                let block_ns = path.join("::");
                scope.current_ns = if saved_ns.is_empty() {
                    block_ns
                } else {
                    format!("{saved_ns}::{block_ns}")
                };
                resolve_decl_list(items, scope, decls, diags);
                scope.current_ns = saved_ns;
            }
            AstDecl::Namespace(AstNamespaceDecl::Declarative { .. }) => {
                // Already processed in detect_file_namespace
            }
            AstDecl::Using(_) => {
                // Already processed in collect_imports
            }
            AstDecl::Stmt(_) => {
                // Bare statements: no name resolution needed at top level
            }

            AstDecl::Fn(f) => {
                let fqn = full_name(&scope.current_ns, &f.name);
                // Use span-based lookup to get the correct DefId for each overload
                if let Some(def_id) =
                    scope
                        .def_map
                        .get_fn_by_span(&fqn, scope.current_file, f.name_span)
                {
                    // Push generics
                    let generic_names: Vec<(String, SimpleSpan)> = f
                        .generics
                        .iter()
                        .map(|g| (g.name.clone(), g.name_span))
                        .collect();
                    if !generic_names.is_empty() {
                        check_generic_shadows(&generic_names, scope, diags);
                        scope.push_generics(generic_names);
                    }

                    // Resolve param types
                    let params: Vec<ResolvedType> = f
                        .params
                        .iter()
                        .filter_map(|p| match p {
                            AstFnParam::Regular(param) => {
                                Some(resolve_ast_type(&param.ty, scope, diags))
                            }
                            AstFnParam::SelfParam { .. } => None,
                        })
                        .collect();

                    let return_type = f
                        .return_type
                        .as_ref()
                        .map(|t| resolve_ast_type(t, scope, diags))
                        .unwrap_or(ResolvedType::Void);

                    decls.push(ResolvedDecl::Fn { def_id });

                    if !f.generics.is_empty() {
                        scope.pop_layer();
                    }

                    let _ = (params, return_type); // Used for resolution side-effects
                }
            }

            AstDecl::Struct(s) => {
                let fqn = full_name(&scope.current_ns, &s.name);
                if let Some(def_id) = scope.def_map.declared(&fqn, scope.current_file) {
                    let generic_names: Vec<(String, SimpleSpan)> = s
                        .generics
                        .iter()
                        .map(|g| (g.name.clone(), g.name_span))
                        .collect();
                    if !generic_names.is_empty() {
                        check_generic_shadows(&generic_names, scope, diags);
                        scope.push_generics(generic_names);
                    }

                    // Resolve field types
                    for member in &s.members {
                        if let AstStructMember::Field(field) = member {
                            resolve_ast_type(&field.ty, scope, diags);
                        }
                    }

                    decls.push(ResolvedDecl::Struct { def_id });

                    if !s.generics.is_empty() {
                        scope.pop_layer();
                    }
                }
            }

            AstDecl::Class(c) => {
                let fqn = full_name(&scope.current_ns, &c.name);
                if let Some(def_id) = scope.def_map.declared(&fqn, scope.current_file) {
                    let generic_names: Vec<(String, SimpleSpan)> = c
                        .generics
                        .iter()
                        .map(|g| (g.name.clone(), g.name_span))
                        .collect();
                    if !generic_names.is_empty() {
                        check_generic_shadows(&generic_names, scope, diags);
                        scope.push_generics(generic_names);
                    }

                    // Resolve field types
                    for member in &c.members {
                        if let AstStructMember::Field(field) = member {
                            resolve_ast_type(&field.ty, scope, diags);
                        }
                    }

                    decls.push(ResolvedDecl::Class { def_id });
                    if let Some(hooks) = hooks_of_class(c)
                        && let Some(impl_id) = find_impl_id(&hooks, scope)
                    {
                        decls.push(ResolvedDecl::Impl { def_id: impl_id });
                    }

                    if !c.generics.is_empty() {
                        scope.pop_layer();
                    }
                }
            }

            AstDecl::Entity(e) => {
                let fqn = full_name(&scope.current_ns, &e.name);
                if let Some(def_id) = scope.def_map.declared(&fqn, scope.current_file) {
                    let generic_names: Vec<(String, SimpleSpan)> = e
                        .generics
                        .iter()
                        .map(|g| (g.name.clone(), g.name_span))
                        .collect();
                    if !generic_names.is_empty() {
                        check_generic_shadows(&generic_names, scope, diags);
                        scope.push_generics(generic_names);
                    }

                    // Resolve property types
                    for prop in &e.properties {
                        resolve_ast_type(&prop.ty, scope, diags);
                    }

                    // Resolve component slot names
                    for slot in &e.component_slots {
                        let slot_result = scope.resolve_type(&slot.component);
                        match slot_result {
                            LookupResult::Def(comp_id) => {
                                let entry = scope.def_map.get_entry(comp_id);
                                if !matches!(
                                    entry.kind,
                                    DefKind::Component | DefKind::ExternComponent
                                ) {
                                    diags.push(
                                        ResolutionError::NotAComponent {
                                            name: slot.component.clone(),
                                            file: scope.current_file,
                                            span: slot.component_span,
                                        }
                                        .into(),
                                    );
                                }
                            }
                            _ => {
                                let suggestion = get_suggestion(&slot.component, scope);
                                diags.push(
                                    ResolutionError::UnresolvedName {
                                        name: slot.component.clone(),
                                        file: scope.current_file,
                                        span: slot.component_span,
                                        suggestion,
                                    }
                                    .into(),
                                );
                            }
                        }
                    }

                    decls.push(ResolvedDecl::Entity { def_id });

                    // Set self type for hooks/methods
                    scope.self_type = Some(def_id);
                    if let Some(methods) = &e.inherent_impl
                        && let Some(impl_id) = find_impl_id(methods, scope)
                    {
                        resolve_impl_signatures(methods, scope, diags);
                        decls.push(ResolvedDecl::Impl { def_id: impl_id });
                    }
                    if let Some(hooks) = hooks_of_entity(e)
                        && let Some(impl_id) = find_impl_id(&hooks, scope)
                    {
                        resolve_impl_signatures(&hooks, scope, diags);
                        decls.push(ResolvedDecl::Impl { def_id: impl_id });
                    }
                    scope.self_type = None;
                    if !e.generics.is_empty() {
                        scope.pop_layer();
                    }
                }
            }

            AstDecl::Enum(e) => {
                let fqn = full_name(&scope.current_ns, &e.name);
                if let Some(def_id) = scope.def_map.declared(&fqn, scope.current_file) {
                    let generic_names: Vec<(String, SimpleSpan)> = e
                        .generics
                        .iter()
                        .map(|g| (g.name.clone(), g.name_span))
                        .collect();
                    if !generic_names.is_empty() {
                        check_generic_shadows(&generic_names, scope, diags);
                        scope.push_generics(generic_names);
                    }

                    let names = e.variants.iter().map(|one| (&one.name, one.name_span));
                    reject_repeated(names, scope.current_file, diags);
                    for variant in &e.variants {
                        let fields = variant.fields.iter().flatten();
                        let names = fields.map(|field| (&field.name, field.name_span));
                        let names = names.filter(|(name, _)| !name.is_empty());
                        reject_repeated(names, scope.current_file, diags);
                    }

                    // Resolve variant field types
                    for variant in &e.variants {
                        if let Some(fields) = &variant.fields {
                            for field in fields {
                                resolve_ast_type(&field.ty, scope, diags);
                            }
                        }
                    }

                    decls.push(ResolvedDecl::Enum { def_id });

                    if !e.generics.is_empty() {
                        scope.pop_layer();
                    }
                }
            }

            AstDecl::Contract(c) => {
                let fqn = full_name(&scope.current_ns, &c.name);
                if let Some(def_id) = scope.def_map.declared(&fqn, scope.current_file) {
                    let generic_names: Vec<(String, SimpleSpan)> = c
                        .generics
                        .iter()
                        .map(|g| (g.name.clone(), g.name_span))
                        .collect();
                    if !generic_names.is_empty() {
                        check_generic_shadows(&generic_names, scope, diags);
                        scope.push_generics(generic_names);
                    }

                    // Resolve member signatures
                    for member in &c.members {
                        match member {
                            AstContractMember::FnSig(sig) => {
                                for param in &sig.params {
                                    match param {
                                        AstFnParam::Regular(p) => {
                                            resolve_ast_type(&p.ty, scope, diags);
                                        }
                                        AstFnParam::SelfParam { .. } => {}
                                    }
                                }
                                if let Some(ret) = &sig.return_type {
                                    resolve_ast_type(ret, scope, diags);
                                }
                            }
                            AstContractMember::OpSig(sig) => {
                                for p in &sig.params {
                                    resolve_ast_type(&p.ty, scope, diags);
                                }
                                if let Some(ret) = &sig.return_type {
                                    resolve_ast_type(ret, scope, diags);
                                }
                            }
                        }
                    }

                    decls.push(ResolvedDecl::Contract { def_id });

                    if !c.generics.is_empty() {
                        scope.pop_layer();
                    }
                }
            }

            AstDecl::Impl(imp) => {
                // Push impl-level generic params BEFORE resolving the target type so that
                // `impl<T> Box<T>` resolves `T` in `Box<T>` correctly.
                let generic_names: Vec<(String, SimpleSpan)> = imp
                    .generics
                    .iter()
                    .map(|g| (g.name.clone(), g.name_span))
                    .collect();
                if !generic_names.is_empty() {
                    check_generic_shadows(&generic_names, scope, diags);
                    scope.push_generics(generic_names);
                }

                // Resolve target type (T must already be in scope for `impl<T> Box<T>`)
                let target_result = resolve_ast_type(&imp.target, scope, diags);

                // Resolve contract type if present
                let contract_type = imp
                    .contract
                    .as_ref()
                    .map(|c| resolve_ast_type(c, scope, diags));

                if let Some(impl_id) = find_impl_id(imp, scope) {
                    // Set self type from target
                    if let ResolvedType::Named { def_id, .. } = &target_result {
                        scope.self_type = Some(*def_id);
                    }
                    resolve_impl_signatures(imp, scope, diags);
                    scope.self_type = None;
                    decls.push(ResolvedDecl::Impl { def_id: impl_id });
                }

                if !imp.generics.is_empty() {
                    scope.pop_layer();
                }

                let _ = contract_type; // Used for resolution side-effects
            }

            AstDecl::Component(c) => {
                let fqn = full_name(&scope.current_ns, &c.name);
                if let Some(def_id) = scope.def_map.declared(&fqn, scope.current_file) {
                    for member in &c.members {
                        if let AstComponentMember::Field(field) = member {
                            resolve_ast_type(&field.ty, scope, diags);
                        }
                    }
                    decls.push(ResolvedDecl::Component { def_id });
                }
            }

            AstDecl::Extern(ext) => match ext {
                AstExternDecl::Fn(_, sig) => {
                    let fqn = full_name(&scope.current_ns, &sig.name);
                    // Use span-based lookup to get the correct DefId for each overload
                    if let Some(def_id) =
                        scope
                            .def_map
                            .get_fn_by_span(&fqn, scope.current_file, sig.name_span)
                    {
                        for param in &sig.params {
                            match param {
                                AstFnParam::Regular(p) => {
                                    resolve_ast_type(&p.ty, scope, diags);
                                }
                                AstFnParam::SelfParam { .. } => {}
                            }
                        }
                        if let Some(ret) = &sig.return_type {
                            resolve_ast_type(ret, scope, diags);
                        }
                        decls.push(ResolvedDecl::ExternFn { def_id });
                    }
                }
                AstExternDecl::Component(_, c) => {
                    let fqn = full_name(&scope.current_ns, &c.name);
                    if let Some(def_id) = scope.def_map.declared(&fqn, scope.current_file) {
                        decls.push(ResolvedDecl::ExternComponent { def_id });
                    }
                }
            },

            AstDecl::Const(c) => {
                let fqn = full_name(&scope.current_ns, &c.name);
                if let Some(def_id) = scope.def_map.declared(&fqn, scope.current_file) {
                    resolve_ast_type(&c.ty, scope, diags);
                    decls.push(ResolvedDecl::Const { def_id });
                }
            }

            AstDecl::Global(g) => {
                let fqn = full_name(&scope.current_ns, &g.name);
                if let Some(def_id) = scope.def_map.declared(&fqn, scope.current_file) {
                    resolve_ast_type(&g.ty, scope, diags);
                    decls.push(ResolvedDecl::Global { def_id });
                }
            }

            AstDecl::Attribute(a) => {
                let fqn = full_name(&scope.current_ns, &a.name);
                if let Some(def_id) = scope.def_map.declared(&fqn, scope.current_file) {
                    decls.push(ResolvedDecl::AttributeDef { def_id });
                }
            }
        }
    }
}

/// Resolve an AstType to a ResolvedType.
pub fn resolve_ast_type(
    ty: &AstType,
    scope: &ScopeChain<'_>,
    diags: &mut Vec<Diagnostic>,
) -> ResolvedType {
    match ty {
        AstType::Named { name, span } => match scope.resolve_type(name) {
            LookupResult::Def(def_id) => {
                check_type_arguments(name, 0, *span, scope, diags);
                ResolvedType::Named {
                    def_id,
                    type_args: Vec::new(),
                }
            }
            LookupResult::Primitive(tag) => ResolvedType::Primitive(tag),
            LookupResult::GenericParam(name) => ResolvedType::GenericParam(name),
            LookupResult::PreludeType(name) => {
                check_type_arguments(&name, 0, *span, scope, diags);
                ResolvedType::PreludeType(name)
            }
            LookupResult::PreludeContract(name) => ResolvedType::PreludeContract(name),
            LookupResult::Ambiguous(candidates) => {
                let cand_info: Vec<(FileId, SimpleSpan, String)> = candidates
                    .iter()
                    .map(|(id, fqn)| {
                        let entry = scope.def_map.get_entry(*id);
                        (entry.file_id, entry.name_span, fqn.clone())
                    })
                    .collect();
                diags.push(
                    ResolutionError::AmbiguousName {
                        name: name.clone(),
                        file: scope.current_file,
                        span: *span,
                        candidates: cand_info,
                    }
                    .into(),
                );
                ResolvedType::Error
            }
            LookupResult::NotFound => {
                let suggestion = get_suggestion(name, scope);
                diags.push(
                    ResolutionError::UnresolvedName {
                        name: name.clone(),
                        file: scope.current_file,
                        span: *span,
                        suggestion,
                    }
                    .into(),
                );
                ResolvedType::Error
            }
        },
        AstType::Generic { name, args, span } => {
            let outer = match scope.resolve_type(name) {
                LookupResult::Def(def_id) => Some(ResolvedType::Named {
                    def_id,
                    type_args: Vec::new(),
                }),
                LookupResult::PreludeType(_) => None, // Will be handled below
                LookupResult::PreludeContract(_) => None,
                LookupResult::NotFound => {
                    let suggestion = get_suggestion(name, scope);
                    diags.push(
                        ResolutionError::UnresolvedName {
                            name: name.clone(),
                            file: scope.current_file,
                            span: *span,
                            suggestion,
                        }
                        .into(),
                    );
                    return ResolvedType::Error;
                }
                _ => None,
            };

            check_type_arguments(name, args.len(), *span, scope, diags);
            let resolved_args: Vec<ResolvedType> = args
                .iter()
                .map(|a| resolve_ast_type(a, scope, diags))
                .collect();

            if let Some(ResolvedType::Named { def_id, .. }) = outer {
                ResolvedType::Named {
                    def_id,
                    type_args: resolved_args,
                }
            } else {
                // Prelude generic type (Option<T>, Result<T, E>, etc.)
                ResolvedType::PreludeType(name.clone())
            }
        }
        AstType::Array { elem, .. } => {
            let resolved_elem = resolve_ast_type(elem, scope, diags);
            ResolvedType::Array(Box::new(resolved_elem))
        }
        AstType::Func { params, ret, .. } => {
            let resolved_params: Vec<ResolvedType> = params
                .iter()
                .map(|p| resolve_ast_type(p, scope, diags))
                .collect();
            let resolved_ret = ret
                .as_ref()
                .map(|r| resolve_ast_type(r, scope, diags))
                .unwrap_or(ResolvedType::Void);
            ResolvedType::Func {
                params: resolved_params,
                ret: Box::new(resolved_ret),
            }
        }
        AstType::Void { .. } => ResolvedType::Void,
    }
}

fn check_type_arguments(
    name: &str,
    given: usize,
    span: SimpleSpan,
    scope: &ScopeChain<'_>,
    diags: &mut Vec<Diagnostic>,
) {
    let place = Place {
        file: scope.current_file,
        namespace: &scope.current_ns,
    };
    diags.extend(type_arguments::check(
        name,
        given,
        span,
        scope.def_map,
        place,
    ));
}

/// Check if any generic parameter shadows an existing type and emit W0003.
/// Get a suggestion string for an unresolved name.
fn get_suggestion(name: &str, scope: &ScopeChain<'_>) -> Option<String> {
    let visible = scope.visible_names();
    let suggestions = suggest::suggest_similar(name, &visible, scope.def_map);
    suggest::format_suggestions(&suggestions)
}

fn check_generic_shadows(
    generic_names: &[(String, SimpleSpan)],
    scope: &ScopeChain<'_>,
    diags: &mut Vec<Diagnostic>,
) {
    for (name, span) in generic_names {
        // Check if the name resolves to something already
        match scope.resolve_type(name) {
            LookupResult::NotFound => {} // Good -- no shadow
            _ => {
                diags.push(
                    ResolutionError::GenericShadow {
                        name: name.clone(),
                        file: scope.current_file,
                        span: *span,
                    }
                    .into(),
                );
            }
        }
    }
}

/// The definition of an impl block. Impls have no names, so the place tells.
fn find_impl_id(imp: &AstImplDecl, scope: &ScopeChain) -> Option<DefId> {
    let mut blocks = scope.def_map.impl_blocks.iter().copied();
    blocks.find(|&id| {
        let entry = scope.def_map.get_entry(id);
        entry.file_id == scope.current_file && entry.span == imp.span
    })
}

/// Resolve the types of parameters and results of the methods in an impl block.
fn resolve_impl_signatures(imp: &AstImplDecl, scope: &mut ScopeChain, diags: &mut Vec<Diagnostic>) {
    for member in &imp.members {
        match member {
            AstImplMember::Fn(f) => {
                let method_generics: Vec<(String, SimpleSpan)> = f
                    .generics
                    .iter()
                    .map(|generic| (generic.name.clone(), generic.name_span))
                    .collect();
                if !method_generics.is_empty() {
                    check_generic_shadows(&method_generics, scope, diags);
                    scope.push_generics(method_generics);
                }
                for param in &f.params {
                    match param {
                        AstFnParam::Regular(p) => {
                            resolve_ast_type(&p.ty, scope, diags);
                        }
                        AstFnParam::SelfParam { .. } => {}
                    }
                }
                if let Some(ret) = &f.return_type {
                    resolve_ast_type(ret, scope, diags);
                }
                if !f.generics.is_empty() {
                    scope.pop_layer();
                }
            }
            AstImplMember::Op(op) => {
                for p in &op.params {
                    resolve_ast_type(&p.ty, scope, diags);
                }
                if let Some(ret) = &op.return_type {
                    resolve_ast_type(ret, scope, diags);
                }
            }
        }
    }
}
