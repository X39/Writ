//! Control flow type checking (if expressions, blocks).

use chumsky::span::SimpleSpan;

use super::super::error::TypeError;
use super::super::ir::{TypedArm, TypedExpr, TypedPattern};
use super::{Blocks, CheckCtx, check_block, check_else, check_expr, check_pattern};
use crate::ast::expr::{AstExpr, AstPattern};

pub(super) fn check_if(
    ctx: &mut CheckCtx,
    condition: &AstExpr,
    then_block: &[crate::ast::stmt::AstStmt],
    else_block: Option<&AstExpr>,
    span: SimpleSpan,
    blocks: Blocks,
) -> TypedExpr {
    let typed_cond = check_expr(ctx, condition);
    let cond_ty = typed_cond.ty();
    let bool_ty = ctx.interner.bool_ty();

    if !ctx.is_error(cond_ty) && cond_ty != bool_ty {
        ctx.emit_error(TypeError::TypeMismatch {
            expected: "bool".to_string(),
            found: ctx.display_ty(cond_ty),
            expected_span: typed_cond.span(),
            found_span: typed_cond.span(),
            file: ctx.current_file,
            help: Some("if condition must be bool".to_string()),
        });
    }

    // Check then block
    let then_typed = check_block(ctx, then_block, span, blocks);
    let then_ty = then_typed.ty();

    // Check else block
    if let Some(else_expr) = else_block {
        let else_typed = check_else(ctx, else_expr, blocks);
        let else_ty = else_typed.ty();

        // Unify branch types
        let result_ty = if ctx.is_error(then_ty) || ctx.is_error(else_ty) {
            ctx.interner.error()
        } else if ctx
            .unify
            .unify(then_ty, else_ty, &mut ctx.interner)
            .is_err()
        {
            ctx.emit_error(TypeError::TypeMismatch {
                expected: ctx.display_ty(then_ty),
                found: ctx.display_ty(else_ty),
                expected_span: then_typed.span(),
                found_span: else_typed.span(),
                file: ctx.current_file,
                help: Some("if/else branches must have the same type".to_string()),
            })
        } else {
            then_ty
        };

        TypedExpr::If {
            ty: result_ty,
            span,
            condition: Box::new(typed_cond),
            then_branch: Box::new(then_typed),
            else_branch: Some(Box::new(else_typed)),
        }
    } else {
        // No else: type is void
        TypedExpr::If {
            ty: ctx.interner.void(),
            span,
            condition: Box::new(typed_cond),
            then_branch: Box::new(then_typed),
            else_branch: None,
        }
    }
}

pub(super) fn check_if_let(
    ctx: &mut CheckCtx,
    pattern: &AstPattern,
    value: &AstExpr,
    then_block: &[crate::ast::stmt::AstStmt],
    else_block: Option<&AstExpr>,
    span: SimpleSpan,
    blocks: Blocks,
) -> TypedExpr {
    let typed_value = check_expr(ctx, value);
    let value_ty = typed_value.ty();

    // Check then block with pattern bindings
    ctx.local_env.push_scope();
    let typed_pattern = check_pattern(ctx, pattern, value_ty);
    let then_typed = check_block(ctx, then_block, span, blocks);
    let then_ty = then_typed.ty();
    ctx.local_env.pop_scope();

    let (ty, otherwise) = if let Some(else_expr) = else_block {
        let else_typed = check_else(ctx, else_expr, blocks);
        let else_ty = else_typed.ty();

        let result_ty = if ctx.is_error(then_ty) || ctx.is_error(else_ty) {
            ctx.interner.error()
        } else if ctx
            .unify
            .unify(then_ty, else_ty, &mut ctx.interner)
            .is_err()
        {
            ctx.emit_error(TypeError::TypeMismatch {
                expected: ctx.display_ty(then_ty),
                found: ctx.display_ty(else_ty),
                expected_span: then_typed.span(),
                found_span: else_typed.span(),
                file: ctx.current_file,
                help: Some("if-let branches must have the same type".to_string()),
            })
        } else {
            then_ty
        };
        (result_ty, else_typed)
    } else {
        let nothing = TypedExpr::Block {
            ty: ctx.interner.void(),
            span,
            stmts: Vec::new(),
            tail: None,
        };
        (ctx.interner.void(), nothing)
    };

    // It is a match with one pattern and everything else.
    TypedExpr::Match {
        ty,
        span,
        scrutinee: Box::new(typed_value),
        arms: vec![
            TypedArm {
                pattern: typed_pattern,
                span: then_typed.span(),
                body: then_typed,
            },
            TypedArm {
                pattern: TypedPattern::Wildcard { span },
                span: otherwise.span(),
                body: otherwise,
            },
        ],
    }
}
