//! Pass 2: Body resolver.
//!
//! Walks every declaration body in the AST, resolving all identifier and type
//! references against the DefMap populated by Pass 1.
//!
//! ## SPLIT-11 review (Phase 63)
//!
//! Reviewed for split opportunities at 849 lines. Conclusion: no split.
//! The file contains Pass 2 of name resolution: `resolve_bodies`, `process_usings`,
//! `resolve_decl_list` (413 lines — a match on all AstDecl variants), `resolve_ast_type`,
//! and small helpers. `resolve_decl_list` is the core algorithm — extracting individual
//! variant handlers (30-50 lines each) into separate files would fragment the resolver's
//! control flow without clarity gain. The file is under 2x the 500-line target.

use std::cell::Cell;

use chumsky::span::SimpleSpan;
use writ_diagnostics::{Diagnostic, FileId};

use crate::ast::Ast;
use crate::ast::decl::{
    AstComponentMember, AstContractMember, AstDecl, AstExternDecl, AstFnParam, AstImplDecl,
    AstImplMember, AstNamespaceDecl, AstStructMember,
};
use crate::ast::types::AstType;
use crate::resolve::def_map::{DefId, DefKind, DefMap};
use crate::resolve::error::ResolutionError;
use crate::resolve::impls::{hooks_of_class, hooks_of_entity};
use crate::resolve::ir::{ResolvedDecl, ResolvedType};
use crate::resolve::prelude;
use crate::resolve::scope::{LookupResult, ScopeChain, UsingEntry};
use crate::resolve::suggest;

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

        // Process using declarations first
        process_usings(&ast.items, &mut scope, &mut all_diags);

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

/// Process using declarations, adding them to the scope.
fn process_usings(items: &[AstDecl], scope: &mut ScopeChain<'_>, diags: &mut Vec<Diagnostic>) {
    for item in items {
        if let AstDecl::Using(using) = item {
            let path = &using.path;

            // Glob import: `using Status::*;`
            // Path ends with "*" when the parser sees ::* suffix.
            if path.last().map(|s| s.as_str() == "*").unwrap_or(false) {
                if path.len() < 2 {
                    continue; // malformed -- parser should have rejected
                }
                let enum_path = &path[..path.len() - 1];
                let enum_fqn = enum_path.join("::");

                // Prelude types (e.g., Option) are valid but vacuous --
                // None/Some are already injected at sub-prelude priority.
                if prelude::PRELUDE_TYPE_NAMES.contains(&enum_fqn.as_str()) {
                    continue;
                }

                // Verify the name refers to an enum in the DefMap.
                if let Some(enum_def_id) = scope.def_map.get(&enum_fqn) {
                    let entry = scope.def_map.get_entry(enum_def_id);
                    if entry.kind != DefKind::Enum {
                        let suggestion = get_suggestion(&enum_fqn, scope);
                        diags.push(
                            ResolutionError::UnresolvedName {
                                name: format!("{enum_fqn} (not an enum)"),
                                file: scope.current_file,
                                span: using.span,
                                suggestion,
                            }
                            .into(),
                        );
                        continue;
                    }

                    // Enum variants are not stored individually in the DefMap -- they live in
                    // the AST. Walk `items` to find the matching enum declaration and extract
                    // variant names. Each variant gets a UsingEntry so that bare `Active` in
                    // value position resolves through the using-import step in resolve_type
                    // to `Status::Active`, which resolve_qualified_path handles by returning
                    // the enum's DefId (variant validation happens in the type checker).
                    let variant_names = find_enum_variants(items, &enum_fqn, &scope.current_ns);
                    for variant_name in variant_names {
                        // Conflict detection: if another glob import already introduced this
                        // variant name, emit an ambiguity error immediately (the resolver
                        // doesn't walk function bodies, so we can't rely on use-site detection).
                        let conflict = scope.active_usings.iter().any(|existing| {
                            existing.alias == variant_name
                                && existing
                                    .target_fqn
                                    .as_deref()
                                    .map(|fqn| fqn.contains("::"))
                                    .unwrap_or(false)
                        });
                        if conflict {
                            diags.push(
                                ResolutionError::AmbiguousName {
                                    name: variant_name.clone(),
                                    file: scope.current_file,
                                    span: using.span,
                                    candidates: Vec::new(),
                                }
                                .into(),
                            );
                        }
                        // The target FQN is `EnumFqn::VariantName` -- used in resolve_type
                        // step 5. resolve_qualified_path handles `Enum::Variant` paths by
                        // detecting that the prefix resolves to an Enum DefId.
                        let target_fqn = format!("{enum_fqn}::{variant_name}");
                        scope.active_usings.push(UsingEntry {
                            alias: variant_name,
                            target_ns: None,
                            target_fqn: Some(target_fqn),
                            span: using.span,
                            used: Cell::new(true),
                        });
                    }
                } else {
                    let suggestion = get_suggestion(&enum_fqn, scope);
                    diags.push(
                        ResolutionError::UnresolvedName {
                            name: enum_fqn,
                            file: scope.current_file,
                            span: using.span,
                            suggestion,
                        }
                        .into(),
                    );
                }
                continue;
            }

            if path.len() == 1 {
                // Namespace import: `using survival;`
                let ns_name = &path[0];
                // Verify namespace exists
                if scope
                    .def_map
                    .namespace_members
                    .contains_key(ns_name.as_str())
                {
                    scope.active_usings.push(UsingEntry {
                        alias: ns_name.clone(),
                        target_ns: Some(ns_name.clone()),
                        target_fqn: None,
                        span: using.span,
                        used: Cell::new(false),
                    });
                } else {
                    diags.push(
                        ResolutionError::UnresolvedNamespace {
                            name: ns_name.clone(),
                            file: scope.current_file,
                            span: using.span,
                        }
                        .into(),
                    );
                }
            } else if path.len() >= 2 {
                // Specific import: `using survival::HealthPotion;`
                let fqn = path.join("::");
                let terminal = path.last().unwrap().clone();
                let alias = using.alias.clone().unwrap_or(terminal);

                // Check if the FQN resolves
                if scope.def_map.get(&fqn).is_some() {
                    scope.active_usings.push(UsingEntry {
                        alias,
                        target_ns: None,
                        target_fqn: Some(fqn),
                        span: using.span,
                        used: Cell::new(false),
                    });
                } else {
                    // Try as namespace import (all-but-last is a namespace)
                    let ns = path[..path.len() - 1].join("::");
                    if scope.def_map.namespace_members.contains_key(ns.as_str()) {
                        // Namespace import with terminal
                        scope.active_usings.push(UsingEntry {
                            alias,
                            target_ns: Some(ns),
                            target_fqn: None,
                            span: using.span,
                            used: Cell::new(false),
                        });
                    } else {
                        let suggestion = get_suggestion(&fqn, scope);
                        diags.push(
                            ResolutionError::UnresolvedName {
                                name: fqn,
                                file: scope.current_file,
                                span: using.span,
                                suggestion,
                            }
                            .into(),
                        );
                    }
                }
            }
        }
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
                // Already processed in process_usings
            }
            AstDecl::Stmt(_) => {
                // Bare statements: no name resolution needed at top level
            }

            AstDecl::Fn(f) => {
                let fqn = make_fqn(&scope.current_ns, &f.name);
                // Use span-based lookup to get the correct DefId for each overload
                if let Some(def_id) =
                    scope
                        .def_map
                        .get_fn_by_span(&fqn, scope.current_file, &f.name, f.name_span)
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
                let fqn = make_fqn(&scope.current_ns, &s.name);
                if let Some(def_id) = scope.def_map.get(&fqn).or_else(|| {
                    scope
                        .def_map
                        .file_private
                        .get(&scope.current_file)
                        .and_then(|m| m.get(&s.name).copied())
                }) {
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
                let fqn = make_fqn(&scope.current_ns, &c.name);
                if let Some(def_id) = scope.def_map.get(&fqn).or_else(|| {
                    scope
                        .def_map
                        .file_private
                        .get(&scope.current_file)
                        .and_then(|m| m.get(&c.name).copied())
                }) {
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
                let fqn = make_fqn(&scope.current_ns, &e.name);
                if let Some(def_id) = scope.def_map.get(&fqn).or_else(|| {
                    scope
                        .def_map
                        .file_private
                        .get(&scope.current_file)
                        .and_then(|m| m.get(&e.name).copied())
                }) {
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
                }
            }

            AstDecl::Enum(e) => {
                let fqn = make_fqn(&scope.current_ns, &e.name);
                if let Some(def_id) = scope.def_map.get(&fqn).or_else(|| {
                    scope
                        .def_map
                        .file_private
                        .get(&scope.current_file)
                        .and_then(|m| m.get(&e.name).copied())
                }) {
                    let generic_names: Vec<(String, SimpleSpan)> = e
                        .generics
                        .iter()
                        .map(|g| (g.name.clone(), g.name_span))
                        .collect();
                    if !generic_names.is_empty() {
                        check_generic_shadows(&generic_names, scope, diags);
                        scope.push_generics(generic_names);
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
                let fqn = make_fqn(&scope.current_ns, &c.name);
                if let Some(def_id) = scope.def_map.get(&fqn).or_else(|| {
                    scope
                        .def_map
                        .file_private
                        .get(&scope.current_file)
                        .and_then(|m| m.get(&c.name).copied())
                }) {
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
                let fqn = make_fqn(&scope.current_ns, &c.name);
                if let Some(def_id) = scope.def_map.get(&fqn).or_else(|| {
                    scope
                        .def_map
                        .file_private
                        .get(&scope.current_file)
                        .and_then(|m| m.get(&c.name).copied())
                }) {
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
                    let fqn = make_fqn(&scope.current_ns, &sig.name);
                    // Use span-based lookup to get the correct DefId for each overload
                    if let Some(def_id) = scope.def_map.get_fn_by_span(
                        &fqn,
                        scope.current_file,
                        &sig.name,
                        sig.name_span,
                    ) {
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
                    let fqn = make_fqn(&scope.current_ns, &c.name);
                    if let Some(def_id) = scope.def_map.get(&fqn).or_else(|| {
                        scope
                            .def_map
                            .file_private
                            .get(&scope.current_file)
                            .and_then(|m| m.get(&c.name).copied())
                    }) {
                        decls.push(ResolvedDecl::ExternComponent { def_id });
                    }
                }
            },

            AstDecl::Const(c) => {
                let fqn = make_fqn(&scope.current_ns, &c.name);
                if let Some(def_id) = scope.def_map.get(&fqn).or_else(|| {
                    scope
                        .def_map
                        .file_private
                        .get(&scope.current_file)
                        .and_then(|m| m.get(&c.name).copied())
                }) {
                    resolve_ast_type(&c.ty, scope, diags);
                    decls.push(ResolvedDecl::Const { def_id });
                }
            }

            AstDecl::Global(g) => {
                let fqn = make_fqn(&scope.current_ns, &g.name);
                if let Some(def_id) = scope.def_map.get(&fqn).or_else(|| {
                    scope
                        .def_map
                        .file_private
                        .get(&scope.current_file)
                        .and_then(|m| m.get(&g.name).copied())
                }) {
                    resolve_ast_type(&g.ty, scope, diags);
                    decls.push(ResolvedDecl::Global { def_id });
                }
            }

            AstDecl::Attribute(a) => {
                let fqn = make_fqn(&scope.current_ns, &a.name);
                if let Some(def_id) = scope.def_map.get(&fqn).or_else(|| {
                    scope
                        .def_map
                        .file_private
                        .get(&scope.current_file)
                        .and_then(|m| m.get(&a.name).copied())
                }) {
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
            LookupResult::Def(def_id) => ResolvedType::Named {
                def_id,
                type_args: Vec::new(),
            },
            LookupResult::Primitive(tag) => ResolvedType::Primitive(tag),
            LookupResult::GenericParam(name) => ResolvedType::GenericParam(name),
            LookupResult::PreludeType(name) => ResolvedType::PreludeType(name),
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
            LookupResult::VisibilityError(def_id) => {
                let entry = scope.def_map.get_entry(def_id);
                diags.push(
                    ResolutionError::VisibilityViolation {
                        name: name.clone(),
                        file: scope.current_file,
                        span: *span,
                        defined_in: entry.file_id,
                        defined_span: entry.name_span,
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

/// Find the variant names for an enum identified by `enum_fqn` in the given items list.
///
/// Enum variants are NOT stored in the DefMap; they live only in the AST. This helper
/// walks the top-level items (and block-namespace items) to find the matching enum
/// declaration and extract variant names.
///
/// `enum_fqn` is the fully-qualified enum name (e.g., "Status" or "game::Status").
/// `current_ns` is the resolver's current namespace context.
fn find_enum_variants(items: &[AstDecl], enum_fqn: &str, current_ns: &str) -> Vec<String> {
    for item in items {
        match item {
            AstDecl::Enum(e) => {
                let fqn = if current_ns.is_empty() {
                    e.name.clone()
                } else {
                    format!("{current_ns}::{}", e.name)
                };
                if fqn == enum_fqn {
                    return e.variants.iter().map(|v| v.name.clone()).collect();
                }
            }
            AstDecl::Namespace(AstNamespaceDecl::Block {
                path,
                items: block_items,
                ..
            }) => {
                let block_ns = path.join("::");
                let nested_ns = if current_ns.is_empty() {
                    block_ns
                } else {
                    format!("{current_ns}::{block_ns}")
                };
                let result = find_enum_variants(block_items, enum_fqn, &nested_ns);
                if !result.is_empty() {
                    return result;
                }
            }
            _ => {}
        }
    }
    Vec::new()
}

/// Build a fully-qualified name.
fn make_fqn(ns: &str, name: &str) -> String {
    if ns.is_empty() {
        name.to_string()
    } else {
        format!("{ns}::{name}")
    }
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
