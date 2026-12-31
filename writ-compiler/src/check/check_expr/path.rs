//! Qualified path resolution during type checking.

use chumsky::span::SimpleSpan;

use super::super::error::TypeError;
use super::super::ir::TypedExpr;
use super::super::ty::TyKind;
use super::CheckCtx;
use crate::resolve::def_map::DefKind;

pub(super) fn check_path(ctx: &mut CheckCtx, segments: &[String], span: SimpleSpan) -> TypedExpr {
    // Normalize root-qualified paths: lower/expr.rs encodes `::log` as
    // Path { segments: ["::log"] } (leading "::" prepended to first segment).
    // Strip the prefix before DefMap lookup so "::log" resolves to "log".
    let normalized_segments: Vec<String> = {
        let mut segs = segments.to_vec();
        if let Some(first) = segs.first_mut()
            && let Some(stripped) = first.strip_prefix("::")
        {
            *first = stripped.to_string();
        }
        segs
    };
    let fqn = normalized_segments.join("::");
    if let Some(def_id) = ctx.definition(&segments.join("::"), span) {
        let entry = ctx.def_map.get_entry(def_id);
        match entry.kind {
            DefKind::Fn | DefKind::ExternFn => {
                if let Some(sig) = ctx.type_env.fn_sigs.get(&def_id) {
                    let sig = sig.clone();
                    if entry.kind == DefKind::ExternFn {
                        let ty = super::ident::extern_as_value(ctx, &fqn, span);
                        return TypedExpr::Error { ty, span };
                    }
                    let (params, ret, _) = super::super::infer::instantiate_generic_fn(
                        &sig,
                        &mut ctx.interner,
                        &mut ctx.unify,
                    );
                    let ty = ctx.interner.func(params, ret);
                    return TypedExpr::GlobalRef {
                        ty,
                        span,
                        name: fqn,
                        def_id,
                    };
                }
            }
            DefKind::Const => {
                if let Some(&ty) = ctx.type_env.const_types.get(&def_id) {
                    return TypedExpr::GlobalRef {
                        ty,
                        span,
                        name: fqn,
                        def_id,
                    };
                }
            }
            DefKind::Global => {
                if let Some(&(ty, _)) = ctx.type_env.global_types.get(&def_id) {
                    return TypedExpr::GlobalRef {
                        ty,
                        span,
                        name: fqn,
                        def_id,
                    };
                }
            }
            _ => {}
        }
    }

    // Handle Option::None and Option::Some as constructor expressions.
    if normalized_segments.len() == 2 && normalized_segments[0] == "Option" {
        match normalized_segments[1].as_str() {
            "None" => {
                let infer_var = ctx.unify.new_var();
                let infer_ty = ctx.interner.intern(TyKind::Infer(infer_var));
                let opt_ty = ctx.interner.option(infer_ty);
                return TypedExpr::Var {
                    ty: opt_ty,
                    span,
                    name: "None".to_string(),
                };
            }
            "Some" => {
                // Return a function type fn(T) -> Option<T> for use as a callee.
                let infer_var = ctx.unify.new_var();
                let infer_ty = ctx.interner.intern(TyKind::Infer(infer_var));
                let opt_ty = ctx.interner.option(infer_ty);
                let fn_ty = ctx.interner.func(vec![infer_ty], opt_ty);
                return TypedExpr::Var {
                    ty: fn_ty,
                    span,
                    name: "Some".to_string(),
                };
            }
            _ => {}
        }
    }

    if let [result, variant] = &normalized_segments[..]
        && result == "Result"
        && matches!(variant.as_str(), "Ok" | "Err")
    {
        return super::ident::builtin_variant(ctx, variant, span)
            .expect("the variants of a result are built in");
    }

    // Try enum variant path like `Direction::North`
    if let [enum_path @ .., variant_name] = segments
        && !enum_path.is_empty()
    {
        let enum_def_id_opt = ctx.def_map.find(&enum_path.join("::"), ctx.place());

        if let Some(enum_def_id) = enum_def_id_opt {
            let entry = ctx.def_map.get_entry(enum_def_id);
            if matches!(entry.kind, DefKind::Enum)
                && let Some(variants) = ctx.type_env.enum_variants.get(&enum_def_id)
                && let Some(variant_idx) = variants.iter().position(|v| v.name == *variant_name)
            {
                let enum_base = ctx.interner.intern(TyKind::Enum(enum_def_id));
                let enum_ty = if entry.generics.is_empty() {
                    enum_base
                } else {
                    let namespace = entry.namespace.clone();
                    let name = entry.name.clone();
                    let generic_count = entry.generics.len();
                    let args = (0..generic_count)
                        .map(|_| {
                            let var = ctx.unify.new_var();
                            ctx.interner.intern(TyKind::Infer(var))
                        })
                        .collect();
                    ctx.interner
                        .generic_instance(enum_base, namespace, name, args)
                };
                let fields: Vec<_> = variants[variant_idx].fields.iter().map(|f| f.1).collect();
                if fields.is_empty() {
                    return TypedExpr::NewEnum {
                        ty: enum_ty,
                        span,
                        tag: variant_idx as u16,
                        elements: Vec::new(),
                    };
                }
                // A variant with data is a function that a call gives the data.
                let args = ctx.interner.generic_args(enum_ty).map(<[_]>::to_vec);
                let params = fields
                    .into_iter()
                    .map(|ty| match &args {
                        Some(args) => super::super::infer::substitute(ty, args, &mut ctx.interner),
                        None => ty,
                    })
                    .collect();
                return TypedExpr::Path {
                    ty: ctx.interner.func(params, enum_ty),
                    span,
                    segments: normalized_segments,
                };
            }
        }
    }

    // Truly unresolved: emit error
    let err_ty = ctx.emit_error(TypeError::UndefinedVariable {
        name: segments.join("::"),
        span,
        file: ctx.current_file,
    });
    TypedExpr::Error { ty: err_ty, span }
}

/// The segments of a path that starts at the root, as lowering writes them.
pub(super) fn rooted(full_name: &str) -> Vec<String> {
    let mut segments: Vec<_> = full_name.split("::").map(str::to_string).collect();
    segments[0].insert_str(0, "::");
    segments
}

/// The variant that a call of this path makes, if the path names a variant with data.
pub(super) fn called_variant(ctx: &CheckCtx, callee: &TypedExpr) -> Option<u16> {
    let TypedExpr::Path { ty, segments, .. } = callee else {
        return None;
    };
    let TyKind::Func { ret, .. } = ctx.interner.kind(*ty) else {
        return None;
    };
    let TyKind::Enum(def_id) = ctx.interner.kind(*ret) else {
        return None;
    };
    let variants = ctx.type_env.enum_variants.get(def_id)?;
    let tag = variants
        .iter()
        .position(|one| Some(&one.name) == segments.last())?;
    Some(tag as u16)
}
