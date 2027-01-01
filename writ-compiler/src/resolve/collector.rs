//! Pass 1: Declaration collector.
//!
//! Walks all AST files and collects every top-level declaration into the DefMap.
//! Handles namespace context (both declarative and block forms), visibility,
//! prelude shadow checks, and namespace/path mismatch warnings.

use crate::ast::Ast;
use crate::ast::decl::{
    AstDecl, AstExternDecl, AstImplDecl, AstImplMember, AstNamespaceDecl, AstVisibility,
};
use crate::resolve::def_map::{DefEntry, DefKind, DefMap, DefVis};
use crate::resolve::error::ResolutionError;
use crate::resolve::impls::{hooks_of_class, hooks_of_entity};
use crate::resolve::prelude::{is_builtin_attribute_name, is_prelude_name};
use chumsky::span::SimpleSpan;
use writ_diagnostics::{Diagnostic, FileId, code};

/// Collect all top-level declarations from multiple files into a DefMap.
///
/// Populates the provided `def_map` (which may already contain library-injected entries).
/// `file_paths` maps each FileId to its file path (for W0004 namespace/path mismatch).
///
/// Returns only `Vec<Diagnostic>` since `def_map` is passed in.
pub fn collect_declarations(
    asts: &[(FileId, &Ast)],
    file_paths: &[(FileId, &str)],
    def_map: &mut DefMap,
) -> Vec<Diagnostic> {
    let mut diags = Vec::new();
    let mut impl_counter: usize = 0;

    // Build file path lookup
    let path_map: std::collections::HashMap<FileId, &str> = file_paths.iter().copied().collect();

    for &(file_id, ast) in asts {
        let file_path = path_map.get(&file_id).copied().unwrap_or("");
        let mut ctx = CollectorContext {
            file_id,
            file_path,
            namespace: String::new(),
            impl_counter: &mut impl_counter,
        };
        collect_items(&ast.items, &mut ctx, def_map, &mut diags);
    }

    diags
}

struct CollectorContext<'a> {
    file_id: FileId,
    file_path: &'a str,
    namespace: String,
    impl_counter: &'a mut usize,
}

/// Insert an impl block. It has no name of its own, so it gets a number.
fn insert_impl(
    imp: &AstImplDecl,
    ctx: &mut CollectorContext<'_>,
    def_map: &mut DefMap,
    diags: &mut Vec<Diagnostic>,
) {
    let counter = *ctx.impl_counter;
    *ctx.impl_counter += 1;
    let name = format!("impl#{counter}");
    let fqn = if ctx.namespace.is_empty() {
        name.clone()
    } else {
        format!("{}::{name}", ctx.namespace)
    };
    let entry = DefEntry {
        id: None,
        kind: DefKind::Impl,
        vis: DefVis::Pub,
        file_id: ctx.file_id,
        namespace: ctx.namespace.clone(),
        name,
        name_span: imp.span,
        generics: imp.generics.iter().map(|g| g.name.clone()).collect(),
        span: imp.span,
    };
    def_map.insert(fqn, entry, diags);
}

/// Add the lifecycle hooks of a type. Each is one function of the runtime, so a type has
/// each of them only once.
fn insert_hooks(
    hooks: &AstImplDecl,
    ctx: &mut CollectorContext<'_>,
    def_map: &mut DefMap,
    diags: &mut Vec<Diagnostic>,
) {
    let mut seen: Vec<(&str, SimpleSpan)> = Vec::new();
    for member in &hooks.members {
        let AstImplMember::Fn(hook) = member else {
            continue;
        };
        let Some((_, first)) = seen.iter().find(|(name, _)| *name == hook.name) else {
            seen.push((&hook.name, hook.name_span));
            continue;
        };
        let event = hook.name.trim_start_matches("on_").trim_start_matches("On");
        let message = format!("duplicate definition of `on {}`", event.to_lowercase());
        let error = Diagnostic::error(code::E0001, message)
            .with_primary(ctx.file_id, hook.name_span, "defined again here")
            .with_secondary(ctx.file_id, *first, "first defined here")
            .with_help("a type has each hook only once: put the code of both into one");
        diags.push(error.build());
    }
    insert_impl(hooks, ctx, def_map, diags);
}

fn collect_items(
    items: &[AstDecl],
    ctx: &mut CollectorContext<'_>,
    def_map: &mut DefMap,
    diags: &mut Vec<Diagnostic>,
) {
    for item in items {
        match item {
            AstDecl::Namespace(ns) => match ns {
                AstNamespaceDecl::Declarative { path, span } => {
                    let ns = path.join("::");
                    ctx.namespace = ns.clone();

                    // W0004: Check namespace/path mismatch
                    check_namespace_path_mismatch(&ns, ctx.file_path, ctx.file_id, *span, diags);
                }
                AstNamespaceDecl::Block { path, items, .. } => {
                    let saved_ns = ctx.namespace.clone();
                    let block_ns = path.join("::");
                    ctx.namespace = if saved_ns.is_empty() {
                        block_ns
                    } else {
                        format!("{saved_ns}::{block_ns}")
                    };
                    collect_items(items, ctx, def_map, diags);
                    ctx.namespace = saved_ns;
                }
            },

            AstDecl::Using(_) => {
                // Using declarations are resolved in Pass 2
            }

            AstDecl::Stmt(_) => {
                // Bare statements don't introduce names
            }

            AstDecl::Fn(f) => {
                let vis = ast_vis_to_def_vis(f.vis.as_ref());
                let generics = f.generics.iter().map(|g| g.name.clone()).collect();
                let def_id = try_insert(
                    &f.name,
                    f.name_span,
                    f.span,
                    DefKind::Fn,
                    vis,
                    generics,
                    ctx,
                    def_map,
                    diags,
                );
                if f.is_dialogue
                    && let Some(def_id) = def_id
                {
                    def_map.dialogue_defs.insert(def_id);
                }
            }

            AstDecl::Struct(s) => {
                let vis = ast_vis_to_def_vis(s.vis.as_ref());
                let generics = s.generics.iter().map(|g| g.name.clone()).collect();
                try_insert(
                    &s.name,
                    s.name_span,
                    s.span,
                    DefKind::Struct,
                    vis,
                    generics,
                    ctx,
                    def_map,
                    diags,
                );
            }

            AstDecl::Class(c) => {
                let vis = ast_vis_to_def_vis(c.vis.as_ref());
                let generics = c.generics.iter().map(|g| g.name.clone()).collect();
                try_insert(
                    &c.name,
                    c.name_span,
                    c.span,
                    DefKind::Class,
                    vis,
                    generics,
                    ctx,
                    def_map,
                    diags,
                );
                if let Some(hooks) = hooks_of_class(c) {
                    insert_hooks(&hooks, ctx, def_map, diags);
                }
            }

            AstDecl::Entity(e) => {
                let vis = ast_vis_to_def_vis(e.vis.as_ref());
                let generics = e.generics.iter().map(|g| g.name.clone()).collect();
                try_insert(
                    &e.name,
                    e.name_span,
                    e.span,
                    DefKind::Entity,
                    vis,
                    generics,
                    ctx,
                    def_map,
                    diags,
                );
                if let Some(methods) = &e.inherent_impl {
                    insert_impl(methods, ctx, def_map, diags);
                }
                if let Some(hooks) = hooks_of_entity(e) {
                    insert_hooks(&hooks, ctx, def_map, diags);
                }
            }

            AstDecl::Enum(e) => {
                let vis = ast_vis_to_def_vis(e.vis.as_ref());
                let generics = e.generics.iter().map(|g| g.name.clone()).collect();
                try_insert(
                    &e.name,
                    e.name_span,
                    e.span,
                    DefKind::Enum,
                    vis,
                    generics,
                    ctx,
                    def_map,
                    diags,
                );
            }

            AstDecl::Contract(c) => {
                let vis = ast_vis_to_def_vis(c.vis.as_ref());
                let generics = c.generics.iter().map(|g| g.name.clone()).collect();
                try_insert(
                    &c.name,
                    c.name_span,
                    c.span,
                    DefKind::Contract,
                    vis,
                    generics,
                    ctx,
                    def_map,
                    diags,
                );
            }

            AstDecl::Impl(imp) => insert_impl(imp, ctx, def_map, diags),

            AstDecl::Component(c) => {
                let vis = ast_vis_to_def_vis(c.vis.as_ref());
                try_insert(
                    &c.name,
                    c.name_span,
                    c.span,
                    DefKind::Component,
                    vis,
                    Vec::new(),
                    ctx,
                    def_map,
                    diags,
                );
            }

            AstDecl::Extern(ext) => match ext {
                AstExternDecl::Fn(vis, sig) => {
                    let vis = ast_vis_to_def_vis(vis.as_ref());
                    let generics = sig.generics.iter().map(|g| g.name.clone()).collect();
                    try_insert(
                        &sig.name,
                        sig.name_span,
                        sig.span,
                        DefKind::ExternFn,
                        vis,
                        generics,
                        ctx,
                        def_map,
                        diags,
                    );
                }
                AstExternDecl::Component(vis, c) => {
                    let vis = ast_vis_to_def_vis(vis.as_ref());
                    try_insert(
                        &c.name,
                        c.name_span,
                        c.span,
                        DefKind::ExternComponent,
                        vis,
                        Vec::new(),
                        ctx,
                        def_map,
                        diags,
                    );
                }
            },

            AstDecl::Const(c) => {
                let vis = ast_vis_to_def_vis(c.vis.as_ref());
                try_insert(
                    &c.name,
                    c.name_span,
                    c.span,
                    DefKind::Const,
                    vis,
                    Vec::new(),
                    ctx,
                    def_map,
                    diags,
                );
            }

            AstDecl::Global(g) => {
                let vis = ast_vis_to_def_vis(g.vis.as_ref());
                try_insert(
                    &g.name,
                    g.name_span,
                    g.span,
                    DefKind::Global,
                    vis,
                    Vec::new(),
                    ctx,
                    def_map,
                    diags,
                );
            }

            AstDecl::Attribute(a) => {
                // UATTR-04: Builtin attribute names are reserved
                if is_builtin_attribute_name(&a.name) {
                    diags.push(
                        ResolutionError::BuiltinAttributeShadow {
                            name: a.name.clone(),
                            file: ctx.file_id,
                            span: a.name_span,
                        }
                        .into(),
                    );
                    continue; // do not insert — name is reserved
                }
                let vis = ast_vis_to_def_vis(a.vis.as_ref());
                try_insert(
                    &a.name,
                    a.name_span,
                    a.span,
                    DefKind::AttributeDef,
                    vis,
                    Vec::new(),
                    ctx,
                    def_map,
                    diags,
                );
            }
        }
    }
}

/// Attempt to insert a named declaration into the DefMap.
///
/// Checks for prelude shadow violations before insertion.
#[allow(clippy::too_many_arguments)]
fn try_insert(
    name: &str,
    name_span: SimpleSpan,
    decl_span: SimpleSpan,
    kind: DefKind,
    vis: DefVis,
    generics: Vec<String>,
    ctx: &CollectorContext<'_>,
    def_map: &mut DefMap,
    diags: &mut Vec<Diagnostic>,
) -> Option<crate::resolve::def_map::DefId> {
    // Check prelude shadow
    if is_prelude_name(name) {
        diags.push(
            ResolutionError::PreludeShadow {
                name: name.to_string(),
                file: ctx.file_id,
                span: name_span,
            }
            .into(),
        );
        return None;
    }

    let fqn = if ctx.namespace.is_empty() {
        name.to_string()
    } else {
        format!("{}::{name}", ctx.namespace)
    };

    let entry = DefEntry {
        id: None,
        kind,
        vis,
        file_id: ctx.file_id,
        namespace: ctx.namespace.clone(),
        name: name.to_string(),
        name_span,
        generics,
        span: decl_span,
    };

    Some(def_map.insert(fqn, entry, diags))
}

/// Convert AST visibility to DefVis.
///
/// Default (no visibility annotation) is treated as private.
fn ast_vis_to_def_vis(vis: Option<&AstVisibility>) -> DefVis {
    match vis {
        Some(AstVisibility::Pub) => DefVis::Pub,
        _ => DefVis::Private,
    }
}

/// Check if the file path mirrors the declared namespace.
///
/// Emits W0004 if the namespace path segments don't appear as a suffix
/// of the file's directory path.
fn check_namespace_path_mismatch(
    declared_ns: &str,
    file_path: &str,
    file_id: FileId,
    span: SimpleSpan,
    diags: &mut Vec<Diagnostic>,
) {
    if declared_ns.is_empty() || file_path.is_empty() {
        return;
    }

    // Convert namespace to path segments: "survival::combat" -> "survival/combat"
    let ns_as_path = declared_ns.replace("::", "/");

    // Normalize file path separators to forward slashes
    let normalized_path = file_path.replace('\\', "/");

    // Get the directory portion of the file path (strip the filename)
    let dir_path = if let Some(pos) = normalized_path.rfind('/') {
        &normalized_path[..pos]
    } else {
        ""
    };

    // Check if the directory path ends with the namespace path
    if !dir_path.ends_with(&ns_as_path) {
        diags.push(
            ResolutionError::NamespacePathMismatch {
                declared_ns: declared_ns.to_string(),
                file_path: file_path.to_string(),
                file: file_id,
                span,
            }
            .into(),
        );
    }
}
