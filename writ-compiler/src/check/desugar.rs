//! Desugaring of ?/!/try operators to typed Match expressions.
//!
//! These operators are desugared during type checking so that the output
//! TypedAst contains only Match expressions, not raw UnaryPostfix or Try nodes.
//!
//! The arms are the same patterns that a script can write. Only the unwrapping of an
//! `Option` keeps a form of its own, which the emitter knows.

use chumsky::span::SimpleSpan;

use super::check_expr::{CheckCtx, check_expr};
use super::error::TypeError;
use super::ir::{TypedArm, TypedExpr, TypedPattern};
use super::ty::{Ty, TyKind};
use crate::ast::expr::AstExpr;

/// Desugar `expr?` (null propagation) on Option<T>.
///
/// Produces: `match expr { Some(val) => val, None => return None }`
pub fn desugar_question(ctx: &mut CheckCtx, inner_expr: &AstExpr, span: SimpleSpan) -> TypedExpr {
    ctx.check_leaves_function("?", span);
    let typed_inner = check_expr(ctx, inner_expr);
    let inner_ty = typed_inner.ty();

    // Poison propagation
    if ctx.is_error(inner_ty) {
        return TypedExpr::Match {
            ty: ctx.interner.error(),
            span,
            scrutinee: Box::new(typed_inner),
            arms: Vec::new(),
        };
    }

    match ctx.interner.kind(inner_ty).clone() {
        TyKind::Option(value_ty) => {
            // Verify enclosing function returns Option<_>
            if let Some(ret_ty) = ctx.current_fn_ret {
                match ctx.interner.kind(ret_ty).clone() {
                    TyKind::Option(_) => {
                        // Valid context: desugar to match
                        build_option_question_match(ctx, typed_inner, value_ty, ret_ty, span)
                    }
                    _ => {
                        let err_ty = ctx.emit_error(TypeError::QuestionWrongContext {
                            expected: "Option<_>".to_string(),
                            actual: ctx.display_ty(ret_ty),
                            span,
                            file: ctx.current_file,
                        });
                        TypedExpr::Error { ty: err_ty, span }
                    }
                }
            } else {
                let err_ty = ctx.emit_error(TypeError::QuestionWrongContext {
                    expected: "Option<_>".to_string(),
                    actual: "void".to_string(),
                    span,
                    file: ctx.current_file,
                });
                TypedExpr::Error { ty: err_ty, span }
            }
        }
        _ => {
            let err_ty = ctx.emit_error(TypeError::QuestionOnNonOption {
                found_ty: ctx.display_ty(inner_ty),
                span,
                file: ctx.current_file,
            });
            TypedExpr::Error { ty: err_ty, span }
        }
    }
}

/// Desugar `expr!` (unwrap) on Option<T> or Result<T,E>.
///
/// Option: `match expr { Some(val) => val, None => <crash> }`
/// Result: `match expr { Ok(val) => val, Err(_) => <crash> }`
pub fn desugar_unwrap(ctx: &mut CheckCtx, inner_expr: &AstExpr, span: SimpleSpan) -> TypedExpr {
    let typed_inner = check_expr(ctx, inner_expr);
    let inner_ty = typed_inner.ty();

    if ctx.is_error(inner_ty) {
        return TypedExpr::Match {
            ty: ctx.interner.error(),
            span,
            scrutinee: Box::new(typed_inner),
            arms: Vec::new(),
        };
    }

    match ctx.interner.kind(inner_ty).clone() {
        TyKind::Option(value_ty) => build_unwrap_match(ctx, typed_inner, value_ty, span),
        TyKind::Result(ok_ty, _err_ty) => build_unwrap_match(ctx, typed_inner, ok_ty, span),
        _ => {
            let err_ty = ctx.emit_error(TypeError::QuestionOnNonOption {
                found_ty: ctx.display_ty(inner_ty),
                span,
                file: ctx.current_file,
            });
            TypedExpr::Error { ty: err_ty, span }
        }
    }
}

/// Desugar `try expr` on Result<T,E>.
///
/// Produces: `match expr { Ok(val) => val, Err(e) => return Err(e) }`
pub fn desugar_try(ctx: &mut CheckCtx, inner_expr: &AstExpr, span: SimpleSpan) -> TypedExpr {
    ctx.check_leaves_function("try", span);
    let typed_inner = check_expr(ctx, inner_expr);
    let inner_ty = typed_inner.ty();

    if ctx.is_error(inner_ty) {
        return TypedExpr::Match {
            ty: ctx.interner.error(),
            span,
            scrutinee: Box::new(typed_inner),
            arms: Vec::new(),
        };
    }

    match ctx.interner.kind(inner_ty).clone() {
        TyKind::Result(ok_ty, err_ty) => {
            // Verify enclosing function returns Result<_, E>
            if let Some(ret_ty) = ctx.current_fn_ret {
                match ctx.interner.kind(ret_ty).clone() {
                    TyKind::Result(_, ret_err_ty) => {
                        // Check error types are compatible
                        if !ctx.is_error(err_ty) && !ctx.is_error(ret_err_ty) {
                            let _ = ctx.unify.unify(err_ty, ret_err_ty, &mut ctx.interner);
                        }
                        build_try_match(ctx, typed_inner, ok_ty, err_ty, ret_ty, span)
                    }
                    _ => {
                        let err = ctx.emit_error(TypeError::TryOnNonResult {
                            found_ty: format!(
                                "enclosing function returns `{}`, not Result",
                                ctx.display_ty(ret_ty)
                            ),
                            span,
                            file: ctx.current_file,
                        });
                        TypedExpr::Error { ty: err, span }
                    }
                }
            } else {
                let err = ctx.emit_error(TypeError::TryOnNonResult {
                    found_ty: "try used outside function".to_string(),
                    span,
                    file: ctx.current_file,
                });
                TypedExpr::Error { ty: err, span }
            }
        }
        _ => {
            let err_ty = ctx.emit_error(TypeError::TryOnNonResult {
                found_ty: ctx.display_ty(inner_ty),
                span,
                file: ctx.current_file,
            });
            TypedExpr::Error { ty: err_ty, span }
        }
    }
}

// ============================================================================
// Match builders
// ============================================================================

/// The pattern `Some(name)`, `Ok(name)` or `Err(name)`.
fn holds(
    ty: Ty,
    variant_name: &str,
    tag: u16,
    name: &str,
    held: Ty,
    span: SimpleSpan,
) -> TypedPattern {
    TypedPattern::EnumVariant {
        ty,
        variant_name: variant_name.to_string(),
        tag,
        bindings: vec![TypedPattern::Variable {
            name: name.to_string(),
            ty: held,
            span,
        }],
        span,
    }
}

/// A match with the value as the first way and leaving as the second.
fn value_or_leave(
    scrutinee: TypedExpr,
    pattern: TypedPattern,
    value: TypedExpr,
    otherwise: TypedPattern,
    leave: TypedExpr,
    span: SimpleSpan,
) -> TypedExpr {
    TypedExpr::Match {
        ty: value.ty(),
        span,
        scrutinee: Box::new(scrutinee),
        arms: vec![
            TypedArm {
                pattern,
                body: value,
                span,
            },
            TypedArm {
                pattern: otherwise,
                body: leave,
                span,
            },
        ],
    }
}

fn var(ty: Ty, name: &str, span: SimpleSpan) -> TypedExpr {
    TypedExpr::Var {
        ty,
        span,
        name: name.to_string(),
    }
}

fn build_option_question_match(
    ctx: &mut CheckCtx,
    scrutinee: TypedExpr,
    value_ty: Ty,
    ret_ty: Ty,
    span: SimpleSpan,
) -> TypedExpr {
    let name = "__some_val";
    let some = holds(scrutinee.ty(), "Some", 1, name, value_ty, span);
    let leave = TypedExpr::Return {
        ty: ctx.interner.void(),
        span,
        value: Some(Box::new(TypedExpr::Path {
            ty: ret_ty,
            span,
            segments: vec!["None".to_string()],
        })),
    };
    let value = var(value_ty, name, span);
    value_or_leave(
        scrutinee,
        some,
        value,
        TypedPattern::Wildcard { span },
        leave,
        span,
    )
}

fn build_unwrap_match(
    ctx: &mut CheckCtx,
    scrutinee: TypedExpr,
    value_ty: Ty,
    span: SimpleSpan,
) -> TypedExpr {
    let name = "__unwrap_val";
    let is_result = matches!(ctx.interner.kind(scrutinee.ty()), TyKind::Result(..));
    let pattern = if is_result {
        holds(scrutinee.ty(), "Ok", 0, name, value_ty, span)
    } else {
        // The emitter knows this form of an `Option`.
        TypedPattern::Variable {
            name: name.to_string(),
            ty: value_ty,
            span,
        }
    };
    let leave = TypedExpr::Crash {
        ty: value_ty, // crash produces expected type for type continuity
        span,
        message: "unwrap failed: value is None/Err".into(),
    };
    let value = var(value_ty, name, span);
    value_or_leave(
        scrutinee,
        pattern,
        value,
        TypedPattern::Wildcard { span },
        leave,
        span,
    )
}

fn build_try_match(
    ctx: &mut CheckCtx,
    scrutinee: TypedExpr,
    ok_ty: Ty,
    err_ty: Ty,
    ret_ty: Ty,
    span: SimpleSpan,
) -> TypedExpr {
    let ty = scrutinee.ty();
    let ok = holds(ty, "Ok", 0, "__ok_val", ok_ty, span);
    let err = holds(ty, "Err", 1, "__err_val", err_ty, span);
    let leave = TypedExpr::Return {
        ty: ctx.interner.void(),
        span,
        value: Some(Box::new(TypedExpr::Call {
            ty: ret_ty,
            span,
            callee: Box::new(var(ret_ty, "Err", span)),
            args: vec![var(err_ty, "__err_val", span)],
            callee_def_id: None,
            callee_has_receiver: None,
        })),
    };
    let value = var(ok_ty, "__ok_val", span);
    value_or_leave(scrutinee, ok, value, err, leave, span)
}
