//! Match expression and pattern type checking.

use chumsky::span::SimpleSpan;

use super::super::env::Mutability;
use super::super::error::TypeError;
use super::super::ir::{TypedArm, TypedExpr, TypedLiteral, TypedPattern};
use super::super::ty::{Ty, TyKind};
use super::{Blocks, CheckCtx, check_block, check_expr};
use crate::ast::expr::{AstExpr, AstMatchArm, AstPattern, RangeKind};

pub(super) fn check_match(
    ctx: &mut CheckCtx,
    scrutinee: &AstExpr,
    arms: &[AstMatchArm],
    span: SimpleSpan,
    blocks: Blocks,
) -> TypedExpr {
    let typed_scrutinee = check_expr(ctx, scrutinee);
    let scrutinee_ty = typed_scrutinee.ty();

    if arms.is_empty() {
        return TypedExpr::Match {
            ty: ctx.interner.void(),
            span,
            scrutinee: Box::new(typed_scrutinee),
            arms: Vec::new(),
        };
    }

    let mut typed_arms = Vec::new();
    let mut arm_types: Vec<_> = Vec::new();

    for arm in arms {
        ctx.local_env.push_scope();

        // Bind pattern variables
        let typed_pattern = check_pattern(ctx, &arm.pattern, scrutinee_ty);

        // Check body
        let body = check_block(ctx, &arm.body, arm.span, blocks);
        let body_ty = body.ty();

        ctx.local_env.pop_scope();

        arm_types.push(body_ty);
        typed_arms.push(TypedArm {
            pattern: typed_pattern,
            body,
            span: arm.span,
        });
    }

    // Unify all arm types
    let mut result_ty = arm_types[0];
    for (i, &arm_ty) in arm_types.iter().enumerate().skip(1) {
        if ctx.is_error(result_ty) || ctx.is_error(arm_ty) {
            continue;
        }
        if ctx
            .unify
            .unify(result_ty, arm_ty, &mut ctx.interner)
            .is_err()
        {
            ctx.emit_error(TypeError::TypeMismatch {
                expected: ctx.display_ty(result_ty),
                found: ctx.display_ty(arm_ty),
                expected_span: typed_arms[0].span,
                found_span: typed_arms[i].span,
                file: ctx.current_file,
                help: Some("all match arms must have the same type".to_string()),
            });
            result_ty = ctx.interner.error();
            break;
        }
    }

    // Check exhaustiveness for enum types
    super::super::pattern::check_exhaustiveness(ctx, scrutinee_ty, &typed_arms, span);

    TypedExpr::Match {
        ty: result_ty,
        span,
        scrutinee: Box::new(typed_scrutinee),
        arms: typed_arms,
    }
}

pub(super) fn check_pattern(
    ctx: &mut CheckCtx,
    pattern: &AstPattern,
    scrutinee_ty: Ty,
) -> TypedPattern {
    let scrutinee_ty = ctx.unify.resolve_ty_deep(scrutinee_ty, &mut ctx.interner);
    match pattern {
        AstPattern::Wildcard { span } => TypedPattern::Wildcard { span: *span },
        AstPattern::Variable { name, span } => {
            // `None` needs no name of its type. It is no variable.
            if name == "None" && matches!(ctx.interner.kind(scrutinee_ty), TyKind::Option(_)) {
                return check_variant_pattern(
                    ctx,
                    std::slice::from_ref(name),
                    &[],
                    scrutinee_ty,
                    *span,
                );
            }
            if let TyKind::Enum(_) = ctx.interner.kind(scrutinee_ty)
                && let Some(variant) = ctx.def_map.imported_variant(name, ctx.place())
            {
                let path = super::path::rooted(variant);
                return check_variant_pattern(ctx, &path, &[], scrutinee_ty, *span);
            }
            // Bind the variable to the scrutinee type
            ctx.local_env
                .define(name.clone(), scrutinee_ty, Mutability::Immutable, *span);
            TypedPattern::Variable {
                name: name.clone(),
                ty: scrutinee_ty,
                span: *span,
            }
        }
        AstPattern::Literal { expr, span } => {
            // Check the literal expression and verify it's compatible with scrutinee
            let typed_lit = check_expr(ctx, expr);
            let lit_ty = typed_lit.ty();
            if !ctx.is_error(lit_ty)
                && !ctx.is_error(scrutinee_ty)
                && ctx
                    .unify
                    .unify(scrutinee_ty, lit_ty, &mut ctx.interner)
                    .is_err()
            {
                ctx.emit_error(TypeError::TypeMismatch {
                    expected: ctx.display_ty(scrutinee_ty),
                    found: ctx.display_ty(lit_ty),
                    expected_span: *span,
                    found_span: typed_lit.span(),
                    file: ctx.current_file,
                    help: Some("pattern type must match scrutinee type".to_string()),
                });
            }
            // Extract literal value from the typed expression
            match typed_lit {
                TypedExpr::Literal { value, .. } => TypedPattern::Literal { value, span: *span },
                // `null` is another word for `None`.
                TypedExpr::Var { name, .. } if name == "None" => TypedPattern::EnumVariant {
                    ty: scrutinee_ty,
                    variant_name: name,
                    tag: 0,
                    bindings: Vec::new(),
                    span: *span,
                },
                _ => TypedPattern::Wildcard { span: *span },
            }
        }
        AstPattern::EnumDestructure { path, fields, span } => {
            check_variant_pattern(ctx, path, fields, scrutinee_ty, *span)
        }
        AstPattern::Or { patterns, span } => {
            let typed_pats: Vec<TypedPattern> = patterns
                .iter()
                .map(|p| check_pattern(ctx, p, scrutinee_ty))
                .collect();
            // The body can use a name only if every pattern binds it.
            let names: Vec<_> = typed_pats.iter().map(TypedPattern::names).collect();
            let missing = names.iter().flatten().find(|(name, _)| {
                let binds = |one: &Vec<(&str, Ty)>| one.iter().any(|(other, _)| other == name);
                !names.iter().all(binds)
            });
            if let Some((name, _)) = missing {
                let name = name.to_string();
                ctx.emit_error(TypeError::UndefinedVariable {
                    name,
                    span: *span,
                    file: ctx.current_file,
                });
            }
            TypedPattern::Or {
                patterns: typed_pats,
                span: *span,
            }
        }
        AstPattern::Range {
            start,
            kind,
            end,
            span,
        } => {
            let start_typed = check_expr(ctx, start);
            let end_typed = check_expr(ctx, end);
            // Both should be compatible with scrutinee type
            let start_lit = match start_typed {
                TypedExpr::Literal { value, .. } => value,
                _ => TypedLiteral::Int(0),
            };
            let end_lit = match end_typed {
                TypedExpr::Literal { value, .. } => value,
                _ => TypedLiteral::Int(0),
            };
            TypedPattern::Range {
                start: start_lit,
                end: end_lit,
                inclusive: matches!(kind, RangeKind::Inclusive),
                span: *span,
            }
        }
    }
}

/// Check a pattern such as `Way::Left` or `Option::Some(way)`. The name of the type can
/// be left out.
fn check_variant_pattern(
    ctx: &mut CheckCtx,
    path: &[String],
    fields: &[AstPattern],
    scrutinee_ty: Ty,
    span: SimpleSpan,
) -> TypedPattern {
    let name = path.last().map_or("", String::as_str);
    let variants = super::super::pattern::variants_of(ctx, scrutinee_ty);
    let mut enum_def_id = None;
    let type_name = match ctx.interner.kind(scrutinee_ty) {
        TyKind::Enum(def_id) => {
            enum_def_id = Some(*def_id);
            ""
        }
        TyKind::Option(_) => "Option",
        TyKind::Result(..) => "Result",
        _ => "",
    };
    let names_type = match path {
        [written, _] if enum_def_id.is_none() => written == type_name,
        [written @ .., _] if !written.is_empty() => {
            let found = ctx.def_map.find(&written.join("::"), ctx.place());
            found.is_some() && found == enum_def_id
        }
        _ => true,
    };
    let found = variants
        .iter()
        .flatten()
        .position(|(variant, _)| names_type && variant == name);
    let Some(tag) = found else {
        if !ctx.is_error(scrutinee_ty) {
            ctx.emit_error(TypeError::UndefinedVariable {
                name: path.join("::"),
                span,
                file: ctx.current_file,
            });
        }
        // The names are still defined, so that their uses are no more errors.
        let error = ctx.interner.error();
        for field in fields {
            check_pattern(ctx, field, error);
        }
        return TypedPattern::Wildcard { span };
    };

    let types = variants.unwrap_or_default().swap_remove(tag).1;
    if types.len() != fields.len() {
        ctx.emit_error(TypeError::ArityMismatch {
            fn_name: path.join("::"),
            expected: types.len(),
            found: fields.len(),
            call_span: span,
            def_span: span,
            file: ctx.current_file,
        });
    }
    let error = ctx.interner.error();
    let types = types.into_iter().chain(std::iter::repeat(error));
    let bindings = fields.iter().zip(types);
    TypedPattern::EnumVariant {
        ty: scrutinee_ty,
        variant_name: name.to_string(),
        tag: tag as u16,
        bindings: bindings
            .map(|(field, ty)| check_pattern(ctx, field, ty))
            .collect(),
        span,
    }
}
