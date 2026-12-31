//! Binary and unary-prefix operator type checking.

use chumsky::span::SimpleSpan;

use super::super::error::TypeError;
use super::super::ir::TypedExpr;
use super::super::ty::{Ty, TyKind};
use super::CheckCtx;
use super::check_expr;
use super::operators;
use crate::ast::expr::{AstExpr, BinaryOp, PrefixOp};

pub(super) fn check_binary(
    ctx: &mut CheckCtx,
    left: &AstExpr,
    op: &BinaryOp,
    right: &AstExpr,
    span: SimpleSpan,
) -> TypedExpr {
    let typed_left = check_expr(ctx, left);
    let typed_right = check_expr(ctx, right);
    let left_ty = typed_left.ty();
    let right_ty = typed_right.ty();

    // Poison propagation
    if ctx.is_error(left_ty) || ctx.is_error(right_ty) {
        return TypedExpr::Binary {
            ty: ctx.interner.error(),
            span,
            left: Box::new(typed_left),
            op: op.clone(),
            right: Box::new(typed_right),
            contract: None,
        };
    }

    let mut contract = None;
    let result_ty = match op {
        // Arithmetic: both same numeric, result same type
        BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod => {
            // Resolve InferVars before matching — when one operand is a concrete type
            // and the other is an unresolved InferVar (e.g., for-in binding elem_ty),
            // attempt to unify them so the result type is the concrete type.
            let left_resolved = ctx.unify.resolve_ty(left_ty, &ctx.interner);
            let right_resolved = ctx.unify.resolve_ty(right_ty, &ctx.interner);
            // If either side is still an InferVar after resolution, unify with the other.
            if let TyKind::Infer(_) = ctx.interner.kind(left_resolved).clone() {
                let _ = ctx.unify.unify(left_ty, right_ty, &mut ctx.interner);
            } else if let TyKind::Infer(_) = ctx.interner.kind(right_resolved).clone() {
                let _ = ctx.unify.unify(left_ty, right_ty, &mut ctx.interner);
            }
            // Re-resolve after potential unification.
            let left_ty = ctx.unify.resolve_ty(left_ty, &ctx.interner);
            let right_ty = ctx.unify.resolve_ty(right_ty, &ctx.interner);
            let left_kind = ctx.interner.kind(left_ty).clone();
            let right_kind = ctx.interner.kind(right_ty).clone();
            match (&left_kind, &right_kind) {
                (TyKind::Int, TyKind::Int) => ctx.interner.int(),
                (TyKind::Float, TyKind::Float) => ctx.interner.float(),
                // String concatenation for +
                (TyKind::String, TyKind::String) if matches!(op, BinaryOp::Add) => {
                    ctx.interner.string_ty()
                }
                _ => {
                    let (op_str, name) = match op {
                        BinaryOp::Add => ("+", "Add"),
                        BinaryOp::Sub => ("-", "Sub"),
                        BinaryOp::Mul => ("*", "Mul"),
                        BinaryOp::Div => ("/", "Div"),
                        BinaryOp::Mod => ("%", "Mod"),
                        _ => unreachable!(),
                    };
                    let found = operators::find(ctx, left_ty, name, &[&typed_right], span);
                    if let Some(operator) = found {
                        return TypedExpr::Binary {
                            ty: operator.result,
                            span,
                            left: Box::new(typed_left),
                            op: op.clone(),
                            right: Box::new(typed_right),
                            contract: Some(operator.contract),
                        };
                    }
                    ctx.emit_error(TypeError::TypeMismatch {
                        expected: ctx.display_ty(left_ty),
                        found: ctx.display_ty(right_ty),
                        expected_span: typed_left.span(),
                        found_span: typed_right.span(),
                        file: ctx.current_file,
                        help: Some(format!(
                            "operator `{}` requires matching numeric types",
                            op_str
                        )),
                    })
                }
            }
        }

        // Comparison: same type, result bool
        BinaryOp::Lt | BinaryOp::Gt | BinaryOp::LtEq | BinaryOp::GtEq
            if !is_ordered(ctx, left_ty) || !is_ordered(ctx, right_ty) =>
        {
            // a > b is b < a, so the operator of the other operand decides.
            let (less, more) = match op {
                BinaryOp::Lt | BinaryOp::LtEq => (&typed_left, &typed_right),
                _ => (&typed_right, &typed_left),
            };
            let found = operators::find(ctx, less.ty(), "Ord", &[more], span);
            contract = found.map(|operator| operator.contract);
            // a <= b is a < b || a == b.
            let same = matches!(op, BinaryOp::Lt | BinaryOp::Gt)
                || ctx
                    .unify
                    .unify(left_ty, right_ty, &mut ctx.interner)
                    .is_ok();
            if contract.is_some() && same {
                ctx.interner.bool_ty()
            } else {
                ctx.emit_error(TypeError::TypeMismatch {
                    expected: ctx.display_ty(left_ty),
                    found: ctx.display_ty(right_ty),
                    expected_span: typed_left.span(),
                    found_span: typed_right.span(),
                    file: ctx.current_file,
                    help: Some("this comparison requires a type with `operator <`".to_string()),
                })
            }
        }
        BinaryOp::Eq | BinaryOp::NotEq => {
            let same = operators::same_for_equality(ctx, left_ty, right_ty);
            let without = same
                .then(|| operators::without_equality(ctx, left_ty))
                .flatten();
            let is_contract = matches!(ctx.interner.kind(left_ty), TyKind::Contract(_));
            if let Some(without) = without {
                ctx.emit_error(TypeError::NoEquality {
                    ty_name: ctx.display_ty(left_ty),
                    contract_name: ctx.display_ty(without),
                    span,
                    file: ctx.current_file,
                })
            } else if same && !is_contract {
                ctx.interner.bool_ty()
            } else if let Some(operator) =
                operators::find(ctx, left_ty, "Eq", &[&typed_right], span)
            {
                contract = Some(operator.contract);
                ctx.interner.bool_ty()
            } else {
                ctx.emit_error(TypeError::TypeMismatch {
                    expected: ctx.display_ty(left_ty),
                    found: ctx.display_ty(right_ty),
                    expected_span: typed_left.span(),
                    found_span: typed_right.span(),
                    file: ctx.current_file,
                    help: Some("comparison requires matching types".to_string()),
                })
            }
        }
        BinaryOp::Lt | BinaryOp::Gt | BinaryOp::LtEq | BinaryOp::GtEq => {
            if ctx
                .unify
                .unify(left_ty, right_ty, &mut ctx.interner)
                .is_err()
            {
                ctx.emit_error(TypeError::TypeMismatch {
                    expected: ctx.display_ty(left_ty),
                    found: ctx.display_ty(right_ty),
                    expected_span: typed_left.span(),
                    found_span: typed_right.span(),
                    file: ctx.current_file,
                    help: Some("comparison requires matching types".to_string()),
                })
            } else {
                ctx.interner.bool_ty()
            }
        }

        // Logical: both bool, result bool
        BinaryOp::And | BinaryOp::Or => {
            let bool_ty = ctx.interner.bool_ty();
            if left_ty != bool_ty {
                ctx.emit_error(TypeError::TypeMismatch {
                    expected: "bool".to_string(),
                    found: ctx.display_ty(left_ty),
                    expected_span: typed_left.span(),
                    found_span: typed_left.span(),
                    file: ctx.current_file,
                    help: None,
                })
            } else if right_ty != bool_ty {
                ctx.emit_error(TypeError::TypeMismatch {
                    expected: "bool".to_string(),
                    found: ctx.display_ty(right_ty),
                    expected_span: typed_right.span(),
                    found_span: typed_right.span(),
                    file: ctx.current_file,
                    help: None,
                })
            } else {
                bool_ty
            }
        }

        // Bitwise: both int, result int
        BinaryOp::BitAnd | BinaryOp::BitOr | BinaryOp::Shl | BinaryOp::Shr => {
            let int_ty = ctx.interner.int();
            let name = match op {
                BinaryOp::BitAnd => Some("BitAnd"),
                BinaryOp::BitOr => Some("BitOr"),
                _ => None,
            };
            let found = name
                .filter(|_| left_ty != int_ty)
                .and_then(|name| operators::find(ctx, left_ty, name, &[&typed_right], span));
            if let Some(operator) = found {
                contract = Some(operator.contract);
                operator.result
            } else if left_ty != int_ty || right_ty != int_ty {
                ctx.emit_error(TypeError::TypeMismatch {
                    expected: "int".to_string(),
                    found: ctx.display_ty(if left_ty != int_ty { left_ty } else { right_ty }),
                    expected_span: typed_left.span(),
                    found_span: if left_ty != int_ty {
                        typed_left.span()
                    } else {
                        typed_right.span()
                    },
                    file: ctx.current_file,
                    help: Some("bitwise operators require int operands".to_string()),
                })
            } else {
                int_ty
            }
        }
    };

    TypedExpr::Binary {
        ty: result_ty,
        span,
        left: Box::new(typed_left),
        op: op.clone(),
        right: Box::new(typed_right),
        contract,
    }
}

/// Whether the instructions for numbers compare values of this type. What a type
/// without a name yet will be, inference decides.
fn is_ordered(ctx: &mut CheckCtx, ty: Ty) -> bool {
    let ty = ctx.unify.resolve_ty(ty, &ctx.interner);
    matches!(
        ctx.interner.kind(ty),
        TyKind::Int | TyKind::Float | TyKind::Infer(_)
    )
}

pub(super) fn check_unary_prefix(
    ctx: &mut CheckCtx,
    op: &PrefixOp,
    expr: &AstExpr,
    span: SimpleSpan,
) -> TypedExpr {
    let typed_expr = check_expr(ctx, expr);
    let inner_ty = typed_expr.ty();

    if ctx.is_error(inner_ty) {
        return TypedExpr::UnaryPrefix {
            ty: ctx.interner.error(),
            span,
            op: op.clone(),
            expr: Box::new(typed_expr),
        };
    }

    let operator = match op {
        PrefixOp::Neg if !matches!(ctx.interner.kind(inner_ty), TyKind::Int | TyKind::Float) => {
            operators::find(ctx, inner_ty, "Neg", &[], span)
        }
        PrefixOp::Not if *ctx.interner.kind(inner_ty) != TyKind::Bool => {
            operators::find(ctx, inner_ty, "Not", &[], span)
        }
        _ => None,
    };
    if let Some(operator) = operator {
        return operators::call(ctx, operator, typed_expr, Vec::new(), span);
    }

    let result_ty = match op {
        PrefixOp::Neg => match ctx.interner.kind(inner_ty) {
            TyKind::Int => ctx.interner.int(),
            TyKind::Float => ctx.interner.float(),
            _ => ctx.emit_error(TypeError::TypeMismatch {
                expected: "numeric type".to_string(),
                found: ctx.display_ty(inner_ty),
                expected_span: span,
                found_span: typed_expr.span(),
                file: ctx.current_file,
                help: Some("negation requires int or float".to_string()),
            }),
        },
        PrefixOp::Not => {
            let bool_ty = ctx.interner.bool_ty();
            if inner_ty != bool_ty {
                ctx.emit_error(TypeError::TypeMismatch {
                    expected: "bool".to_string(),
                    found: ctx.display_ty(inner_ty),
                    expected_span: span,
                    found_span: typed_expr.span(),
                    file: ctx.current_file,
                    help: None,
                })
            } else {
                bool_ty
            }
        }
        PrefixOp::FromEnd => {
            // ^expr: from-end indexing, inner must be int
            let int_ty = ctx.interner.int();
            if inner_ty != int_ty {
                ctx.emit_error(TypeError::TypeMismatch {
                    expected: "int".to_string(),
                    found: ctx.display_ty(inner_ty),
                    expected_span: span,
                    found_span: typed_expr.span(),
                    file: ctx.current_file,
                    help: None,
                })
            } else {
                int_ty
            }
        }
    };

    TypedExpr::UnaryPrefix {
        ty: result_ty,
        span,
        op: op.clone(),
        expr: Box::new(typed_expr),
    }
}
