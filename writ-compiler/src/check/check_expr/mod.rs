//! Expression type checking — module root.
//!
//! This module is split into focused submodules:
//! - `ident`        — identifier lookup
//! - `path`         — path/qualified-name resolution
//! - `binary`       — binary and unary-prefix operators
//! - `call`         — function call checking
//! - `control`      — if/block control flow
//! - `access`       — member and bracket access
//! - `match_`       — match expressions and patterns
//! - `lambda`       — lambda/closure checking
//! - `operators`    — operators that a type has through a contract
//! - `construction` — `new` struct/class/entity construction and array literals

use chumsky::span::SimpleSpan;
use rustc_hash::FxHashMap;

use crate::ast::expr::{AstExpr, PostfixOp, PrefixOp};
use crate::ast::stmt::AstStmt;
use crate::resolve::def_map::{DefId, DefKind, DefMap, Found, Place};
use crate::resolve::error::ResolutionError;

use super::env::{LocalEnv, TypeEnv};
use super::error::TypeError;
use super::ir::{TypedExpr, TypedLiteral, TypedStmt};
use super::ty::{Ty, TyInterner, TyKind};
use super::unify::UnifyCtx;
use writ_diagnostics::{Diagnostic, FileId};

mod access;
mod binary;
mod call;
mod choice;
mod construction;
mod control;
mod ident;
mod lambda;
mod match_;
mod operators;
mod path;

pub(super) use construction::check_field_defaults;

use access::{check_bracket_access, check_member_access};
use binary::{check_binary, check_unary_prefix};
use call::{check_call, check_generic_call};
use construction::{check_array_lit, check_new_construction};
use control::{check_if, check_if_let};
use ident::check_ident;
use lambda::check_lambda;
use match_::{check_match, check_pattern};
use path::check_path;

/// The loops and handlers around the code that is being checked, inside of one function.
#[derive(Default)]
pub struct Flow {
    /// Where the outermost loop begins, as a place of `LocalEnv`.
    pub first_loop: Option<(usize, usize)>,
    /// How many loops could be left from here: those inside of the innermost `defer`.
    pub loops: usize,
    pub in_defer: bool,
}

/// Central checking context threaded through all checking functions.
pub struct CheckCtx<'def> {
    pub interner: TyInterner,
    pub diags: Vec<Diagnostic>,
    pub def_map: &'def DefMap,
    pub type_env: &'def TypeEnv,
    pub unify: UnifyCtx,
    pub local_env: LocalEnv,
    pub current_fn_ret: Option<Ty>,
    pub current_file: FileId,
    pub self_type: Option<Ty>,
    /// Generic parameters visible in the declaration currently being checked.
    /// Impl-level and method-level parameters share one ordinal space here.
    pub current_generics: FxHashMap<String, u32>,
    /// The contracts that the type parameters in scope fulfil, by their ordinal.
    pub current_bounds: Vec<(u32, Ty)>,
    /// The namespace of the currently-checked function or method (e.g. `"mymod"`).
    /// Set from `DefEntry::namespace` before checking a function/method body.
    /// Used for namespace-prefixed FQN lookup of type annotations in namespaced projects.
    pub current_namespace: String,
    /// Whether the body of a `dlg` is being checked.
    pub in_dialogue: bool,
    /// How often each text of a choice without its own localization key came up in this
    /// dialogue.
    pub choice_texts: FxHashMap<String, u32>,
    pub flow: Flow,
    /// For every `defer` in a loop around the code: the variables from the first place to
    /// the second belong to a round of the loop.
    pub rounds: Vec<((usize, usize), (usize, usize))>,
}

impl CheckCtx<'_> {
    /// Check the body of a loop.
    pub fn in_loop<T>(&mut self, check: impl FnOnce(&mut Self) -> T) -> T {
        let around = self.flow.first_loop;
        let here = self.local_env.next_place();
        self.flow.first_loop = around.or(Some(here));
        self.flow.loops += 1;
        let checked = check(self);
        self.flow.loops -= 1;
        self.flow.first_loop = around;
        checked
    }

    /// Something ends the function. A handler of a `defer` cannot do that, since the
    /// function is ending already.
    pub fn check_leaves_function(&mut self, what: &str, span: SimpleSpan) {
        if self.flow.in_defer {
            self.emit_error(TypeError::LeavesDefer {
                what: what.to_string(),
                span,
                file: self.current_file,
            });
        }
    }

    /// Check if a type is the poison/error type.
    pub fn is_error(&self, ty: Ty) -> bool {
        matches!(self.interner.kind(ty), TyKind::Error)
    }

    /// Emit a type error and return the Error poison type.
    pub fn emit_error(&mut self, err: TypeError) -> Ty {
        self.diags.push(err.into());
        self.interner.error()
    }

    /// Format a type for display in error messages.
    pub fn display_ty(&self, ty: Ty) -> String {
        self.interner.display(ty)
    }

    /// Resolve an annotation using the active declaration's generic scope.
    pub fn resolve_ast_type(&mut self, ty: &crate::ast::types::AstType) -> Ty {
        let generics = self.current_generics.clone();
        super::env::resolve_ast_type_at(
            ty,
            self.def_map,
            &mut self.interner,
            &generics,
            Place {
                file: self.current_file,
                namespace: &self.current_namespace,
            },
        )
    }

    /// The place of the code that is being checked, for the names in it.
    pub fn place(&self) -> Place<'_> {
        Place {
            file: self.current_file,
            namespace: &self.current_namespace,
        }
    }

    /// Look up a name or path. It is an error if imports bring more than one meaning.
    pub fn definition(&mut self, name: &str, span: SimpleSpan) -> Option<DefId> {
        match self.def_map.look_up(name, self.place()) {
            Found::Nothing => None,
            Found::One(def_id, _) => Some(def_id),
            Found::Several(found) => {
                let candidates = found.iter().map(|&def_id| {
                    let entry = self.def_map.get_entry(def_id);
                    (entry.file_id, entry.name_span, entry.full_name())
                });
                let error = ResolutionError::AmbiguousName {
                    name: name.to_string(),
                    file: self.current_file,
                    span,
                    candidates: candidates.collect(),
                };
                self.diags.push(error.into());
                found.first().copied()
            }
        }
    }

    /// Check the language's directional assignment relation and emit a focused
    /// diagnostic on failure. Contract destinations accept a concrete value only
    /// when one structurally matching impl exists for the exact specialization.
    pub fn check_assignable(
        &mut self,
        expected: Ty,
        found: Ty,
        expected_span: SimpleSpan,
        found_span: SimpleSpan,
        help: Option<String>,
    ) -> bool {
        let expected = self.unify.resolve_ty_deep(expected, &mut self.interner);
        let found = self.unify.resolve_ty_deep(found, &mut self.interner);

        if self.is_error(expected) || self.is_error(found) {
            return true;
        }

        let expected_contract = match self.interner.kind(expected) {
            TyKind::Contract(def_id) => Some(*def_id),
            _ => None,
        };
        let Some(contract_def_id) = expected_contract else {
            if self
                .unify
                .unify(expected, found, &mut self.interner)
                .is_ok()
            {
                return true;
            }
            self.emit_error(TypeError::TypeMismatch {
                expected: self.display_ty(expected),
                found: self.display_ty(found),
                expected_span,
                found_span,
                file: self.current_file,
                help,
            });
            return false;
        };

        // Contract values retain their specialization. They are assignable only
        // to the same exact contract type; concrete-to-contract conversion is
        // handled by matching ImplEntry patterns below.
        if matches!(self.interner.kind(found), TyKind::Contract(_)) {
            if super::infer::types_equal_strict(expected, found, &self.interner) {
                return true;
            }
            self.emit_error(TypeError::TypeMismatch {
                expected: self.display_ty(expected),
                found: self.display_ty(found),
                expected_span,
                found_span,
                file: self.current_file,
                help,
            });
            return false;
        }

        let concrete_def_id = match self.interner.kind(found) {
            TyKind::Struct(def_id)
            | TyKind::Class(def_id)
            | TyKind::Entity(def_id)
            | TyKind::Enum(def_id) => Some(*def_id),
            _ => None,
        };

        let matching_impls = concrete_def_id
            .and_then(|def_id| self.type_env.impl_index.get(&def_id))
            .map(|impls| {
                impls
                    .iter()
                    .filter(|implementation| {
                        if implementation.contract_def_id != Some(contract_def_id) {
                            return false;
                        }
                        let Some(contract_pattern) = implementation.contract_ty else {
                            return false;
                        };
                        let Some(mut bindings) = super::infer::match_type_pattern(
                            implementation.target_ty,
                            found,
                            &self.interner,
                        ) else {
                            return false;
                        };
                        super::infer::match_type_pattern_with_bindings(
                            contract_pattern,
                            expected,
                            &self.interner,
                            &mut bindings,
                        )
                    })
                    .count()
            })
            .unwrap_or(0);

        if matching_impls == 1 {
            return true;
        }

        let contract_name = self.display_ty(expected);
        let found_name = self.display_ty(found);
        if matching_impls > 1 {
            self.emit_error(TypeError::AmbiguousImpl {
                target_name: found_name,
                member_name: contract_name,
                candidate_count: matching_impls,
                span: found_span,
                file: self.current_file,
            });
        } else {
            self.emit_error(TypeError::MissingContractImpl {
                ty_name: found_name.clone(),
                contract_name: contract_name.clone(),
                span: found_span,
                file: self.current_file,
                suggestion: format!("add `impl {contract_name} for {found_name}`"),
            });
        }
        false
    }
}

/// Type-check an expression, returning a TypedExpr.
pub fn check_expr(ctx: &mut CheckCtx, expr: &AstExpr) -> TypedExpr {
    match expr {
        AstExpr::IntLit { value, span } => TypedExpr::Literal {
            ty: ctx.interner.int(),
            span: *span,
            value: TypedLiteral::Int(*value),
        },
        AstExpr::FloatLit { value, span } => TypedExpr::Literal {
            ty: ctx.interner.float(),
            span: *span,
            value: TypedLiteral::Float(*value),
        },
        AstExpr::StringLit { value, span } => TypedExpr::Literal {
            ty: ctx.interner.string_ty(),
            span: *span,
            value: TypedLiteral::String(value.clone()),
        },
        AstExpr::BoolLit { value, span } => TypedExpr::Literal {
            ty: ctx.interner.bool_ty(),
            span: *span,
            value: TypedLiteral::Bool(*value),
        },

        AstExpr::Ident { name, span } => check_ident(ctx, name, *span),

        AstExpr::Path { segments, span } => {
            let path = check_path(ctx, segments, *span);
            if path::called_variant(ctx, &path).is_none() {
                return path;
            }
            // Only a call can give a variant its data.
            let TyKind::Func { params, .. } = ctx.interner.kind(path.ty()) else {
                unreachable!("a variant with data is a function");
            };
            let ty = ctx.emit_error(TypeError::ArityMismatch {
                fn_name: segments.join("::"),
                expected: params.len(),
                found: 0,
                call_span: *span,
                def_span: *span,
                file: ctx.current_file,
            });
            TypedExpr::Error { ty, span: *span }
        }

        AstExpr::Binary {
            left,
            op,
            right,
            span,
        } => check_binary(ctx, left, op, right, *span),

        AstExpr::UnaryPrefix { op, expr, span } => check_unary_prefix(ctx, op, expr, *span),

        AstExpr::UnaryPostfix {
            expr: inner,
            op,
            span,
        } => match op {
            PostfixOp::NullPropagate => super::desugar::desugar_question(ctx, inner, *span),
            PostfixOp::Unwrap => super::desugar::desugar_unwrap(ctx, inner, *span),
        },

        AstExpr::Call { callee, args, span } => check_call(ctx, callee, args, *span),

        AstExpr::GenericCall {
            callee,
            type_args,
            args,
            span,
        } => check_generic_call(ctx, callee, type_args, args, *span),

        AstExpr::If {
            condition,
            then_block,
            else_block,
            span,
        } => check_if(
            ctx,
            condition,
            then_block,
            else_block.as_deref(),
            *span,
            Blocks::Code,
        ),

        AstExpr::Block { stmts, span } => check_block(ctx, stmts, *span, Blocks::Code),

        AstExpr::MemberAccess {
            object,
            field,
            field_span,
            span,
        } => check_member_access(ctx, object, field, *field_span, *span),
        AstExpr::BracketAccess {
            object,
            index,
            span,
        } => check_bracket_access(ctx, object, index, *span),
        AstExpr::SelfLit { span } => {
            if let Some(self_ty) = ctx.self_type {
                TypedExpr::SelfRef {
                    ty: self_ty,
                    span: *span,
                }
            } else {
                let err_ty = ctx.emit_error(TypeError::UndefinedVariable {
                    name: "self".to_string(),
                    span: *span,
                    file: ctx.current_file,
                });
                TypedExpr::Error {
                    ty: err_ty,
                    span: *span,
                }
            }
        }
        AstExpr::Match {
            scrutinee,
            arms,
            span,
        } => check_match(ctx, scrutinee, arms, *span, Blocks::Code),
        AstExpr::IfLet {
            pattern,
            value,
            then_block,
            else_block,
            span,
        } => check_if_let(
            ctx,
            pattern,
            value,
            then_block,
            else_block.as_deref(),
            *span,
            Blocks::Code,
        ),
        AstExpr::Lambda {
            params,
            return_type,
            body,
            span,
        } => check_lambda(ctx, params, return_type.as_deref(), body, *span),
        AstExpr::Spawn { expr: inner, span } => {
            let typed_inner = check_expr(ctx, inner);
            if let Some(reason) = unsupported_spawn_reason(ctx, &typed_inner) {
                let ty = ctx.emit_error(TypeError::UnsupportedSpawnTarget {
                    reason: reason.to_string(),
                    span: *span,
                    file: ctx.current_file,
                });
                return TypedExpr::Error { ty, span: *span };
            }
            let inner_ty = typed_inner.ty();
            let task_ty = ctx.interner.task_handle(inner_ty);
            TypedExpr::Spawn {
                ty: task_ty,
                span: *span,
                expr: Box::new(typed_inner),
            }
        }
        AstExpr::Join { expr: inner, span } => {
            let typed_inner = check_expr(ctx, inner);
            let inner_ty = typed_inner.ty();
            let result_ty = if ctx.is_error(inner_ty) {
                ctx.interner.error()
            } else {
                match ctx.interner.kind(inner_ty).clone() {
                    TyKind::TaskHandle(inner) => inner,
                    _ => ctx.emit_error(TypeError::TypeMismatch {
                        expected: "TaskHandle<T>".to_string(),
                        found: ctx.display_ty(inner_ty),
                        expected_span: *span,
                        found_span: typed_inner.span(),
                        file: ctx.current_file,
                        help: Some("join requires a TaskHandle".to_string()),
                    }),
                }
            };
            TypedExpr::Join {
                ty: result_ty,
                span: *span,
                expr: Box::new(typed_inner),
            }
        }
        AstExpr::Cancel { expr: inner, span } => {
            let typed_inner = check_expr(ctx, inner);
            let inner_ty = typed_inner.ty();
            if !ctx.is_error(inner_ty)
                && !matches!(ctx.interner.kind(inner_ty), TyKind::TaskHandle(_))
            {
                ctx.emit_error(TypeError::TypeMismatch {
                    expected: "TaskHandle<T>".to_string(),
                    found: ctx.display_ty(inner_ty),
                    expected_span: *span,
                    found_span: typed_inner.span(),
                    file: ctx.current_file,
                    help: Some("cancel requires a TaskHandle".to_string()),
                });
            }
            TypedExpr::Cancel {
                ty: ctx.interner.void(),
                span: *span,
                expr: Box::new(typed_inner),
            }
        }
        AstExpr::Defer { expr: inner, span } => {
            let here = ctx.local_env.next_place();
            let round = ctx.flow.first_loop.map(|start| (start, here));
            let around = ctx.rounds.len();
            ctx.rounds.extend(round);
            let flow = Flow {
                in_defer: true,
                ..Flow::default()
            };
            let flow = std::mem::replace(&mut ctx.flow, flow);
            let typed_inner = check_expr(ctx, inner);
            ctx.flow = flow;
            ctx.rounds.truncate(around);
            TypedExpr::Defer {
                ty: ctx.interner.void(),
                span: *span,
                expr: Box::new(typed_inner),
            }
        }
        AstExpr::Try { expr: inner, span } => super::desugar::desugar_try(ctx, inner, *span),
        AstExpr::New {
            ty: ast_ty,
            fields,
            span,
        } => check_new_construction(ctx, ast_ty, fields, *span),
        AstExpr::Choice(choice) => choice::check_choice(ctx, choice),
        AstExpr::ArrayLit { elements, span } => check_array_lit(ctx, elements, *span),
        AstExpr::Assign {
            target,
            value,
            span,
        } => {
            let typed_target = if let AstExpr::BracketAccess {
                object,
                index,
                span: target_span,
            } = &**target
            {
                let object = check_expr(ctx, object);
                if access::is_indexed_by_operator(ctx, object.ty()) {
                    let args = [&**index, &**value].map(|arg| check_expr(ctx, arg));
                    let both = [&args[0], &args[1]];
                    let found = operators::find(ctx, object.ty(), "IndexSet", &both, *span);
                    let Some(operator) = found else {
                        return access::no_index(ctx, object, args.into(), "[]=", *span);
                    };
                    return operators::call(ctx, operator, object, args.into(), *span);
                }
                access::check_typed_bracket_access(ctx, object, index, *target_span)
            } else {
                check_expr(ctx, target)
            };
            let typed_value = check_expr(ctx, value);
            let target_ty = typed_target.ty();
            let value_ty = typed_value.ty();

            ctx.check_assignable(
                target_ty,
                value_ty,
                typed_target.span(),
                typed_value.span(),
                None,
            );

            // Check mutability of the assignment target
            super::mutability::check_assignment(ctx, &typed_target, *span);

            TypedExpr::Assign {
                ty: ctx.interner.void(),
                span: *span,
                target: Box::new(typed_target),
                value: Box::new(typed_value),
            }
        }
        AstExpr::Range {
            start,
            kind,
            end,
            span,
        } => {
            let typed_start = start.as_ref().map(|s| check_expr(ctx, s));
            let typed_end = end.as_ref().map(|e| check_expr(ctx, e));

            // If both present, unify their types
            if let (Some(s), Some(e)) = (&typed_start, &typed_end) {
                let s_ty = s.ty();
                let e_ty = e.ty();
                if !ctx.is_error(s_ty) && !ctx.is_error(e_ty) {
                    let _ = ctx.unify.unify(s_ty, e_ty, &mut ctx.interner);
                }
            }

            // Range type is int for now (simplification; proper Range<T> is a runtime type)
            let range_ty = ctx.interner.int();

            TypedExpr::Range {
                ty: range_ty,
                span: *span,
                start: typed_start.map(Box::new),
                end: typed_end.map(Box::new),
                inclusive: matches!(kind, crate::ast::expr::RangeKind::Inclusive),
            }
        }
        AstExpr::FromEnd { expr: inner, span } => {
            let typed_inner = check_expr(ctx, inner);
            let inner_ty = typed_inner.ty();
            let int_ty = ctx.interner.int();
            if !ctx.is_error(inner_ty) && inner_ty != int_ty {
                ctx.emit_error(TypeError::TypeMismatch {
                    expected: "int".to_string(),
                    found: ctx.display_ty(inner_ty),
                    expected_span: *span,
                    found_span: typed_inner.span(),
                    file: ctx.current_file,
                    help: Some("from-end index requires int".to_string()),
                });
            }
            // FromEnd produces an int (the index value)
            TypedExpr::UnaryPrefix {
                ty: int_ty,
                span: *span,
                op: PrefixOp::FromEnd,
                expr: Box::new(typed_inner),
            }
        }

        AstExpr::TypeOf {
            expr: inner_expr,
            span,
        } => {
            // typeof(Expr) — resolve the static type of the inner expression.
            //
            // Special case: when the inner expression is a bare identifier that names a
            // type declaration (struct, class, entity, enum, contract), resolve it as a
            // type rather than as a variable.  Without this, `typeof(Point)` would fail
            // with "undefined variable `Point`" because `check_ident` only recognises
            // functions, constants, and globals.
            let static_ty = match inner_expr.as_ref() {
                AstExpr::Ident { name, .. } => {
                    // Attempt to resolve the name as a type definition.
                    let def_id = ctx.def_map.find(name, ctx.place());
                    if let Some(did) = def_id {
                        let entry = ctx.def_map.get_entry(did);
                        match entry.kind {
                            DefKind::Struct => ctx.interner.intern(TyKind::Struct(did)),
                            DefKind::Class => ctx.interner.intern(TyKind::Class(did)),
                            DefKind::Entity => ctx.interner.intern(TyKind::Entity(did)),
                            DefKind::Enum => ctx.interner.intern(TyKind::Enum(did)),
                            DefKind::Contract => ctx.interner.intern(TyKind::Contract(did)),
                            // Not a type definition — fall through to regular expression checking.
                            _ => {
                                let typed_inner = check_expr(ctx, inner_expr);
                                typed_inner.ty()
                            }
                        }
                    } else {
                        // Name not in def map — fall through to regular expression checking.
                        let typed_inner = check_expr(ctx, inner_expr);
                        typed_inner.ty()
                    }
                }
                _ => {
                    // Non-ident inner expression (e.g. `typeof(x)` for a variable) — check normally.
                    let typed_inner = check_expr(ctx, inner_expr);
                    typed_inner.ty()
                }
            };
            if ctx.is_error(static_ty) {
                return TypedExpr::Error {
                    ty: ctx.interner.error(),
                    span: *span,
                };
            }
            let reflection_ty = ctx.interner.reflection_type(static_ty);
            TypedExpr::TypeOf {
                ty: reflection_ty,
                span: *span,
                static_ty,
            }
        }

        AstExpr::Error { span } => TypedExpr::Error {
            ty: ctx.interner.error(),
            span: *span,
        },
    }
}

/// The task opcodes can start only concrete MethodDef/MethodRef bodies. Keep
/// unsupported dispatch forms out of codegen instead of manufacturing a null
/// metadata token or a hidden thunk.
fn unsupported_spawn_reason(ctx: &CheckCtx<'_>, expr: &TypedExpr) -> Option<&'static str> {
    let TypedExpr::Call {
        callee,
        callee_def_id,
        callee_has_receiver,
        ..
    } = expr
    else {
        return Some("the operand is not a call");
    };

    if ctx.is_error(expr.ty()) || ctx.is_error(callee.ty()) {
        return Some("the call target could not be resolved");
    }

    match callee.as_ref() {
        TypedExpr::Field { receiver, .. } => {
            let receiver_ty = ctx.interner.resolve_infer(receiver.ty());
            match ctx.interner.kind(receiver_ty) {
                TyKind::Struct(_) | TyKind::Class(_) | TyKind::Entity(_) | TyKind::Enum(_)
                    if callee_has_receiver.is_some() =>
                {
                    None
                }
                TyKind::Struct(_) | TyKind::Class(_) | TyKind::Entity(_) | TyKind::Enum(_) => {
                    Some("the concrete method did not resolve to a bytecode body")
                }
                TyKind::Contract(_) | TyKind::GenericParam(_) => {
                    Some("virtual or contract dispatch has no single bytecode body")
                }
                _ => Some("built-in operations do not have spawnable bytecode bodies"),
            }
        }
        _ => {
            let Some(def_id) = callee_def_id else {
                return Some(match callee.as_ref() {
                    TypedExpr::Var { name, .. }
                        if matches!(name.as_str(), "Some" | "None" | "Ok" | "Err") =>
                    {
                        "built-in operations do not have spawnable bytecode bodies"
                    }
                    TypedExpr::Path { segments, .. }
                        if segments.last().is_some_and(|name| {
                            matches!(name.as_str(), "Some" | "None" | "Ok" | "Err")
                        }) =>
                    {
                        "built-in operations do not have spawnable bytecode bodies"
                    }
                    _ => "delegate calls do not name a concrete bytecode body",
                });
            };
            match ctx.def_map.get_entry(*def_id).kind {
                DefKind::Fn if *callee_has_receiver == Some(false) => None,
                DefKind::ExternFn => Some("extern functions do not have bytecode bodies"),
                _ => Some("the call target did not resolve to a bytecode function"),
            }
        }
    }
}

/// What the blocks of an expression hold.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Blocks {
    /// Code, where an expression at the end is the value of a block.
    Code,
    /// The lines of a dialogue. They are all statements, so the blocks have no value.
    Lines,
}

/// Check a list of statements as a block expression.
/// The type of the block is that of an expression at its end. A block that ends with
/// any other statement, or with an expression and a semicolon, has no value.
pub fn check_block_stmts(ctx: &mut CheckCtx, stmts: &[AstStmt], span: SimpleSpan) -> TypedExpr {
    check_block(ctx, stmts, span, Blocks::Code)
}

pub(super) fn check_block(
    ctx: &mut CheckCtx,
    stmts: &[AstStmt],
    span: SimpleSpan,
    blocks: Blocks,
) -> TypedExpr {
    ctx.local_env.push_scope();

    let mut typed_stmts = Vec::new();
    for stmt in stmts {
        typed_stmts.push(match stmt {
            AstStmt::Expr { expr, span } if blocks == Blocks::Lines => TypedStmt::Expr {
                expr: check_line(ctx, expr),
                span: *span,
            },
            _ => super::check_stmt::check_stmt(ctx, stmt),
        });
    }

    ctx.local_env.pop_scope();

    let has_value = blocks == Blocks::Code && !stmts.last().is_some_and(AstStmt::drops_value);
    let block_ty = match typed_stmts.last() {
        Some(TypedStmt::Expr { expr, .. }) if has_value => expr.ty(),
        _ => ctx.interner.void(),
    };

    TypedExpr::Block {
        ty: block_ty,
        span,
        stmts: typed_stmts,
        tail: None,
    }
}

/// Check an expression that is a line of a dialogue.
fn check_line(ctx: &mut CheckCtx, expr: &AstExpr) -> TypedExpr {
    match expr {
        AstExpr::If {
            condition,
            then_block,
            else_block,
            span,
        } => check_if(
            ctx,
            condition,
            then_block,
            else_block.as_deref(),
            *span,
            Blocks::Lines,
        ),
        AstExpr::IfLet {
            pattern,
            value,
            then_block,
            else_block,
            span,
        } => check_if_let(
            ctx,
            pattern,
            value,
            then_block,
            else_block.as_deref(),
            *span,
            Blocks::Lines,
        ),
        AstExpr::Match {
            scrutinee,
            arms,
            span,
        } => check_match(ctx, scrutinee, arms, *span, Blocks::Lines),
        AstExpr::Block { stmts, span } => check_block(ctx, stmts, *span, Blocks::Lines),
        _ => check_expr(ctx, expr),
    }
}

/// Check the branch after an `else`.
fn check_else(ctx: &mut CheckCtx, expr: &AstExpr, blocks: Blocks) -> TypedExpr {
    match blocks {
        Blocks::Code => check_expr(ctx, expr),
        Blocks::Lines => check_line(ctx, expr),
    }
}

/// Report where the body of a function that returns something ends with a value that a
/// semicolon drops, in the body itself or in the branches at its end.
pub(super) fn check_dropped_result(
    ctx: &mut CheckCtx,
    stmts: &[AstStmt],
    body: &TypedExpr,
    ret_ty: Ty,
) {
    let has_value = |ctx: &CheckCtx, ty: Ty| {
        !ctx.is_error(ty) && !matches!(ctx.interner.kind(ty), TyKind::Void)
    };
    let TypedExpr::Block { stmts: typed, .. } = body else {
        return;
    };
    let (Some(last), Some(TypedStmt::Expr { expr: typed, .. })) = (stmts.last(), typed.last())
    else {
        return;
    };
    if !has_value(ctx, ret_ty) {
        return;
    }
    if !has_value(ctx, typed.ty()) {
        if let AstStmt::Expr { expr, .. } = last {
            check_dropped_in(ctx, expr, typed, ret_ty);
        }
    } else if last.drops_value() {
        ctx.emit_error(TypeError::TypeMismatch {
            expected: ctx.display_ty(ret_ty),
            found: "void".to_string(),
            expected_span: typed.span(),
            found_span: typed.span(),
            file: ctx.current_file,
            help: Some("remove the semicolon to return this value".to_string()),
        });
    }
}

fn check_dropped_in(ctx: &mut CheckCtx, expr: &AstExpr, typed: &TypedExpr, ret_ty: Ty) {
    match (expr, typed) {
        (AstExpr::Block { stmts, .. }, _) => check_dropped_result(ctx, stmts, typed, ret_ty),
        (
            AstExpr::If {
                then_block,
                else_block: Some(else_block),
                ..
            }
            | AstExpr::IfLet {
                then_block,
                else_block: Some(else_block),
                ..
            },
            TypedExpr::If {
                then_branch,
                else_branch: Some(else_branch),
                ..
            },
        ) => {
            check_dropped_result(ctx, then_block, then_branch, ret_ty);
            check_dropped_in(ctx, else_block, else_branch, ret_ty);
        }
        (AstExpr::Match { arms, .. }, TypedExpr::Match { arms: typed, .. }) => {
            for (arm, typed) in arms.iter().zip(typed) {
                check_dropped_result(ctx, &arm.body, &typed.body, ret_ty);
            }
        }
        _ => {}
    }
}

/// Find a single function DefId by name (non-overloaded fast path).
/// For overload resolution, use `find_fn_candidates` instead.
pub(super) fn find_fn_def_id(ctx: &CheckCtx, name: &str) -> Option<DefId> {
    let candidates = find_fn_candidates(ctx, name);
    candidates.first().copied()
}

/// Find all function DefId candidates by name, supporting overloaded functions.
///
/// Conditional fn DefIds are filtered out so the checker always resolves calls
/// to the non-conditional fallback (COND-04: args still type-check when call is elided).
pub(super) fn find_fn_candidates(ctx: &CheckCtx, name: &str) -> Vec<DefId> {
    let Some(def_id) = ctx.def_map.find(name, ctx.place()) else {
        return Vec::new();
    };
    let mut found = ctx.def_map.overloads(def_id);
    found.retain(|def_id| {
        let kind = ctx.def_map.get_entry(*def_id).kind;
        matches!(kind, DefKind::Fn | DefKind::ExternFn)
            && !ctx.type_env.conditional_fns.contains_key(def_id)
    });
    found
}
