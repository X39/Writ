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
                    Fields::Places(&[]),
                    scrutinee_ty,
                    *span,
                );
            }
            if let TyKind::Enum(_) = ctx.interner.kind(scrutinee_ty)
                && let Some(variant) = ctx.def_map.imported_variant(name, ctx.place())
            {
                let path = super::path::rooted(variant);
                return check_variant_pattern(ctx, &path, Fields::Places(&[]), scrutinee_ty, *span);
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
            check_variant_pattern(ctx, path, Fields::Places(fields), scrutinee_ty, *span)
        }
        AstPattern::VariantFields {
            path,
            fields,
            rest,
            span,
        } => check_variant_pattern(ctx, path, Fields::Names(fields, *rest), scrutinee_ty, *span),
        AstPattern::Rest { span } => {
            ctx.emit_error(TypeError::MisplacedRest {
                span: *span,
                file: ctx.current_file,
            });
            TypedPattern::Wildcard { span: *span }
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
            } else {
                same_types(ctx, &typed_pats, *span);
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

/// Every way of an or-pattern has to give a name a value of the same type.
fn same_types(ctx: &mut CheckCtx, ways: &[TypedPattern], span: SimpleSpan) {
    let Some((first, others)) = ways.split_first() else {
        return;
    };
    let first = first.names();
    for (name, found) in others.iter().flat_map(TypedPattern::names) {
        let Some((_, expected)) = first.iter().find(|(other, _)| *other == name) else {
            continue;
        };
        let (expected, interner) = (*expected, &mut ctx.interner);
        if ctx.unify.unify(expected, found, interner).is_err() {
            ctx.emit_error(TypeError::TypeMismatch {
                expected: ctx.display_ty(expected),
                found: ctx.display_ty(found),
                expected_span: span,
                found_span: span,
                file: ctx.current_file,
                help: Some(format!("`{name}` needs the same type in every pattern")),
            });
            return;
        }
    }
}

/// The patterns for the data of a variant.
enum Fields<'a> {
    Places(&'a [AstPattern]),
    /// In braces, with whether a `..` leaves out the others.
    Names(&'a [(String, SimpleSpan, AstPattern)], bool),
}

/// Check a pattern such as `Way::Left` or `Option::Some(way)`. The name of the type can
/// be left out.
fn check_variant_pattern(
    ctx: &mut CheckCtx,
    path: &[String],
    fields: Fields,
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
        bind_as_errors(ctx, &fields);
        return TypedPattern::Wildcard { span };
    };

    let types = variants.unwrap_or_default().swap_remove(tag).1;
    let declared = enum_def_id.and_then(|def_id| ctx.type_env.enum_variants.get(&def_id));
    let declared = declared.and_then(|variants| variants.get(tag));
    let braces = declared.is_some_and(|variant| variant.braces);
    if braces != matches!(fields, Fields::Names(..)) {
        let names = declared.iter().flat_map(|variant| &variant.fields);
        let names: Vec<_> = names.map(|(name, _)| name.as_str()).collect();
        ctx.emit_error(TypeError::VariantForm {
            variant: path.join("::"),
            form: super::path::variant_form(&path.join("::"), &names, types.len(), braces),
            span,
            file: ctx.current_file,
        });
        bind_as_errors(ctx, &fields);
        return TypedPattern::Wildcard { span };
    }
    let bindings = match fields {
        Fields::Places(fields) => check_places(ctx, path, fields, &types, span),
        Fields::Names(fields, rest) => {
            let names = declared.iter().flat_map(|variant| &variant.fields);
            let names: Vec<_> = names.map(|(name, _)| name.as_str()).collect();
            check_names(ctx, path, fields, rest, &names, &types, span)
        }
    };
    binds_once(ctx, &bindings, span);
    TypedPattern::EnumVariant {
        ty: scrutinee_ty,
        variant_name: name.to_string(),
        tag: tag as u16,
        bindings,
        span,
    }
}

/// Define the names of patterns whose variant is not known, so that their uses are no more
/// errors.
fn bind_as_errors(ctx: &mut CheckCtx, fields: &Fields) {
    let error = ctx.interner.error();
    match fields {
        Fields::Places(fields) => {
            let fields = fields.iter();
            for field in fields.filter(|field| !matches!(field, AstPattern::Rest { .. })) {
                check_pattern(ctx, field, error);
            }
        }
        Fields::Names(fields, _) => {
            for (_, _, field) in *fields {
                check_pattern(ctx, field, error);
            }
        }
    }
}

/// The patterns in parentheses, one for each field. A `..` stands for those left out.
fn check_places(
    ctx: &mut CheckCtx,
    path: &[String],
    fields: &[AstPattern],
    types: &[Ty],
    span: SimpleSpan,
) -> Vec<TypedPattern> {
    let rest = fields
        .iter()
        .position(|field| matches!(field, AstPattern::Rest { .. }));
    let (before, after) = match rest {
        Some(at) => (&fields[..at], &fields[at + 1..]),
        None => (fields, &[][..]),
    };
    let given = before.len() + after.len();
    let fits = match rest {
        Some(_) => given <= types.len(),
        None => given == types.len(),
    };
    if !fits {
        ctx.emit_error(TypeError::ArityMismatch {
            fn_name: path.join("::"),
            expected: types.len(),
            found: given,
            call_span: span,
            def_span: span,
            file: ctx.current_file,
        });
    }
    let error = ctx.interner.error();
    let left_out = types.len().saturating_sub(given);
    let type_at = |at: usize| types.get(at).copied().unwrap_or(error);
    let mut bindings = Vec::new();
    for (at, field) in before.iter().enumerate() {
        bindings.push(check_pattern(ctx, field, type_at(at)));
    }
    if let Some(at) = rest {
        let span = fields[at].span();
        bindings.extend((0..left_out).map(|_| TypedPattern::Wildcard { span }));
    }
    for (at, field) in after.iter().enumerate() {
        let at = before.len() + left_out + at;
        bindings.push(check_pattern(ctx, field, type_at(at)));
    }
    bindings
}

/// The patterns in braces, in the order of the declaration.
fn check_names(
    ctx: &mut CheckCtx,
    path: &[String],
    fields: &[(String, SimpleSpan, AstPattern)],
    rest: bool,
    names: &[&str],
    types: &[Ty],
    span: SimpleSpan,
) -> Vec<TypedPattern> {
    let mut given: Vec<Option<(SimpleSpan, TypedPattern)>> = names.iter().map(|_| None).collect();
    let error = ctx.interner.error();
    for (name, name_span, pattern) in fields {
        let at = names.iter().position(|own| own == name);
        let pattern = check_pattern(ctx, pattern, at.map_or(error, |at| types[at]));
        let Some(at) = at else {
            ctx.emit_error(TypeError::UnknownField {
                ty_name: path.join("::"),
                field_name: name.clone(),
                span: *name_span,
                file: ctx.current_file,
            });
            continue;
        };
        if given[at].is_some() {
            ctx.emit_error(TypeError::PatternBindsTwice {
                name: name.clone(),
                span: *name_span,
                file: ctx.current_file,
            });
            continue;
        }
        given[at] = Some((*name_span, pattern));
    }
    let missing = given.iter().zip(names).filter(|(one, _)| one.is_none());
    let missing: Vec<_> = missing.map(|(_, name)| name.to_string()).collect();
    if !rest && !missing.is_empty() {
        ctx.emit_error(TypeError::PatternMissesFields {
            fields: missing,
            span,
            file: ctx.current_file,
        });
    }
    let given = given.into_iter();
    given
        .map(|one| one.map_or(TypedPattern::Wildcard { span }, |(_, pattern)| pattern))
        .collect()
}

/// Two parts of a pattern cannot bind the same name.
fn binds_once(ctx: &mut CheckCtx, parts: &[TypedPattern], span: SimpleSpan) {
    let mut seen: Vec<&str> = Vec::new();
    for part in parts {
        let mut names: Vec<_> = part.names().into_iter().map(|(name, _)| name).collect();
        names.dedup();
        if let Some(name) = names.iter().find(|name| seen.contains(name)) {
            ctx.emit_error(TypeError::PatternBindsTwice {
                name: name.to_string(),
                span,
                file: ctx.current_file,
            });
            return;
        }
        seen.extend(names);
    }
}
