//! Ranges, and the index in `[]`, which can count from the end and leave out an end of a
//! range (spec 1.6.6 to 1.6.9).

use chumsky::span::SimpleSpan;

use super::super::error::TypeError;
use super::super::ir::{TypedExpr, TypedLiteral};
use super::super::ty::{Ty, TyKind};
use super::{CheckCtx, check_expr};
use crate::ast::expr::{AstExpr, PrefixOp, RangeKind};

/// The type argument of a `Range<T>`.
pub(in crate::check) fn range_of(ctx: &mut CheckCtx, ty: Ty) -> Option<Ty> {
    let ty = ctx.unify.resolve_ty_deep(ty, &mut ctx.interner);
    let TyKind::Struct(def_id) = *ctx.interner.kind(ty) else {
        return None;
    };
    if ctx.def_map.get("writ::Range") != Some(def_id) {
        return None;
    }
    ctx.interner.generic_args(ty)?.first().copied()
}

/// A range that is not directly in `[]`.
pub(super) fn check_range(
    ctx: &mut CheckCtx,
    start: Option<&AstExpr>,
    kind: &RangeKind,
    end: Option<&AstExpr>,
    span: SimpleSpan,
) -> TypedExpr {
    let start = start.map(|start| check_expr(ctx, start));
    let end = end.map(|end| check_expr(ctx, end));
    match (start, end) {
        (Some(start), Some(end)) => range(ctx, start, kind, end, span),
        _ => only_in_brackets(ctx, "a range without a start or an end", span),
    }
}

/// Report something that only says where it is together with an array or a string.
pub(super) fn only_in_brackets(
    ctx: &mut CheckCtx,
    what: &'static str,
    span: SimpleSpan,
) -> TypedExpr {
    let ty = ctx.emit_error(TypeError::OnlyInBrackets {
        what,
        span,
        file: ctx.current_file,
    });
    TypedExpr::Error { ty, span }
}

/// The index of an array or a string.
pub(super) fn check_index(ctx: &mut CheckCtx, index: &AstExpr) -> TypedExpr {
    let AstExpr::Range {
        start,
        kind,
        end,
        span,
    } = index
    else {
        return check_position(ctx, index);
    };
    let (span, int) = (*span, ctx.interner.int());
    let zero = || TypedExpr::Literal {
        ty: int,
        span,
        value: TypedLiteral::Int(0),
    };
    let start = match start {
        Some(start) => check_position(ctx, start),
        None => zero(),
    };
    match end {
        Some(end) => {
            let end = check_position(ctx, end);
            range(ctx, start, kind, end, span)
        }
        // Without an end the part goes to `^0`.
        None => {
            let end = from_end(ctx, zero(), span);
            range(ctx, start, &RangeKind::Exclusive, end, span)
        }
    }
}

fn check_position(ctx: &mut CheckCtx, position: &AstExpr) -> TypedExpr {
    let AstExpr::FromEnd { expr, span } = position else {
        return check_expr(ctx, position);
    };
    let count = check_expr(ctx, expr);
    let int = ctx.interner.int();
    let help = Some("from-end index requires int".to_string());
    if !ctx.check_assignable(int, count.ty(), *span, count.span(), help) {
        let ty = ctx.interner.error();
        return TypedExpr::Error { ty, span: *span };
    }
    from_end(ctx, count, *span)
}

fn from_end(ctx: &mut CheckCtx, count: TypedExpr, span: SimpleSpan) -> TypedExpr {
    TypedExpr::UnaryPrefix {
        ty: ctx.interner.int(),
        span,
        op: PrefixOp::FromEnd,
        expr: Box::new(count),
    }
}

fn range(
    ctx: &mut CheckCtx,
    start: TypedExpr,
    kind: &RangeKind,
    end: TypedExpr,
    span: SimpleSpan,
) -> TypedExpr {
    let (of, other) = (start.ty(), end.ty());
    let fits = !ctx.is_error(of)
        && !ctx.is_error(other)
        && ctx.check_assignable(of, other, start.span(), end.span(), None);
    let definition = ctx.def_map.get("writ::Range").filter(|_| fits);
    let Some(definition) = definition else {
        let ty = ctx.interner.error();
        return TypedExpr::Error { ty, span };
    };
    let base = ctx.interner.intern(TyKind::Struct(definition));
    let of = ctx.unify.resolve_ty_deep(of, &mut ctx.interner);
    TypedExpr::Range {
        ty: ctx
            .interner
            .generic_instance(base, "writ".into(), "Range".into(), vec![of]),
        span,
        start: Some(Box::new(start)),
        end: Some(Box::new(end)),
        inclusive: matches!(kind, RangeKind::Inclusive),
    }
}
