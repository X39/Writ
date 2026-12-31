//! Checks that a match handles every value.

use chumsky::span::SimpleSpan;

use super::check_expr::CheckCtx;
use super::error::TypeError;
use super::infer::substitute;
use super::ir::{TypedArm, TypedLiteral, TypedPattern};
use super::ty::{Ty, TyKind};

/// Check that the arms of a match cover every value of an enum, an `Option`, a
/// `Result` or a bool. Numbers and texts have too many values to ask for all of them.
pub fn check_exhaustiveness(
    ctx: &mut CheckCtx,
    scrutinee_ty: Ty,
    arms: &[TypedArm],
    match_span: SimpleSpan,
) {
    let scrutinee_ty = ctx.unify.resolve_ty_deep(scrutinee_ty, &mut ctx.interner);
    let Some(variants) = variants_of(ctx, scrutinee_ty) else {
        return;
    };
    let rows: Vec<_> = arms.iter().map(|arm| vec![&arm.pattern]).collect();
    if variants.is_empty() || missed(ctx, &rows, &[scrutinee_ty]).is_none() {
        return;
    }
    // Something is missing: name it for each variant.
    let missing_variants = (0..variants.len())
        .filter_map(|tag| missed_in(ctx, &rows, &variants, tag, &[]))
        .map(|mut values| values.swap_remove(0))
        .collect();
    let error = TypeError::NonExhaustiveMatch {
        missing_variants,
        match_span,
        file: ctx.current_file,
    };
    ctx.diags.push(error.into());
}

/// The variants of a type with the types of their data, in the order of the tags. None
/// for a type whose values cannot be listed.
pub(super) fn variants_of(ctx: &mut CheckCtx, ty: Ty) -> Option<Vec<(String, Vec<Ty>)>> {
    let named = |name: &str, types: Vec<Ty>| (name.to_string(), types);
    match ctx.interner.kind(ty).clone() {
        TyKind::Bool => Some(vec![named("false", vec![]), named("true", vec![])]),
        TyKind::Option(value) => Some(vec![named("None", vec![]), named("Some", vec![value])]),
        TyKind::Result(ok, err) => Some(vec![named("Ok", vec![ok]), named("Err", vec![err])]),
        TyKind::Enum(def_id) => {
            let args = ctx.interner.generic_args(ty).map(<[Ty]>::to_vec);
            let variants = ctx.type_env.enum_variants.get(&def_id)?;
            let variants = variants.iter().map(|variant| {
                let types = variant.fields.iter().map(|(_, ty)| match &args {
                    Some(args) => substitute(*ty, args, &mut ctx.interner),
                    None => *ty,
                });
                (variant.name.clone(), types.collect())
            });
            Some(variants.collect())
        }
        _ => None,
    }
}

/// A list of values, one for each type, that no row of patterns matches.
fn missed(ctx: &mut CheckCtx, rows: &[Vec<&TypedPattern>], types: &[Ty]) -> Option<Vec<String>> {
    let (first, rest) = match types {
        [] if rows.is_empty() => return Some(Vec::new()),
        [] => return None,
        [first, rest @ ..] => (*first, rest),
    };
    let anything = |pattern: &TypedPattern| {
        matches!(
            pattern,
            TypedPattern::Wildcard { .. } | TypedPattern::Variable { .. }
        )
    };
    let rows = &without_or(rows);
    if !rows.iter().all(|row| anything(row[0]))
        && let Some(variants) = variants_of(ctx, first)
    {
        return (0..variants.len()).find_map(|tag| missed_in(ctx, rows, &variants, tag, rest));
    }
    // Other patterns match single values of very many.
    let rows = rows.iter().filter(|row| anything(row[0]));
    let rows: Vec<_> = rows.map(|row| row[1..].to_vec()).collect();
    let mut values = missed(ctx, &rows, rest)?;
    values.insert(0, "_".to_string());
    Some(values)
}

/// Like `missed`, for values that begin with one variant.
fn missed_in(
    ctx: &mut CheckCtx,
    rows: &[Vec<&TypedPattern>],
    variants: &[(String, Vec<Ty>)],
    tag: usize,
    rest: &[Ty],
) -> Option<Vec<String>> {
    const ANYTHING: &TypedPattern = &TypedPattern::Wildcard {
        span: SimpleSpan {
            start: 0,
            end: 0,
            context: (),
        },
    };
    let (name, types) = &variants[tag];
    let rows = without_or(rows).into_iter().filter_map(|row| {
        let mut patterns: Vec<&TypedPattern> = match row[0] {
            TypedPattern::Wildcard { .. } | TypedPattern::Variable { .. } => {
                vec![ANYTHING; types.len()]
            }
            TypedPattern::EnumVariant {
                tag: own, bindings, ..
            } if usize::from(*own) == tag => bindings.iter().collect(),
            TypedPattern::Literal {
                value: TypedLiteral::Bool(value),
                ..
            } if usize::from(*value) == tag => Vec::new(),
            _ => return None,
        };
        // A pattern with too few parts is an error of its own.
        patterns.resize(types.len(), ANYTHING);
        patterns.extend(&row[1..]);
        Some(patterns)
    });
    let rows: Vec<_> = rows.collect();
    let types_left: Vec<_> = types.iter().chain(rest).copied().collect();
    let mut values = missed(ctx, &rows, &types_left)?;
    let data: Vec<_> = values.drain(..types.len()).collect();
    let value = if data.iter().all(|one| one == "_") {
        name.clone()
    } else {
        format!("{name}({})", data.join(", "))
    };
    values.insert(0, value);
    Some(values)
}

/// One row for each way of an or-pattern at the beginning.
fn without_or<'a>(rows: &[Vec<&'a TypedPattern>]) -> Vec<Vec<&'a TypedPattern>> {
    let mut flat = Vec::new();
    for row in rows {
        if let TypedPattern::Or { patterns, .. } = row[0] {
            let ways = patterns.iter().map(|pattern| {
                let mut way = row.clone();
                way[0] = pattern;
                way
            });
            flat.extend(without_or(&ways.collect::<Vec<_>>()));
        } else {
            flat.push(row.clone());
        }
    }
    flat
}
