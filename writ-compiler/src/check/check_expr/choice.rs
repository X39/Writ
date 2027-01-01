//! The choices of a dialogue (spec 1.14.4): `$ choice<Kind>(a: 1) { "Text" (b: 2) { } }` is
//! a new `Kind` with its options.

use chumsky::span::SimpleSpan;

use super::super::env::FieldSig;
use super::super::error::TypeError;
use super::super::ir::{TypedExpr, TypedLiteral};
use super::super::ty::{Ty, TyKind};
use super::construction::{Given, construct, construction_target};
use super::lambda::check_lambda_body;
use super::{Blocks, CheckCtx, check_expr, operators};
use crate::ast::expr::{AstChoice, AstChoiceArg, AstChoiceText, AstChoiceValue};
use crate::lower::dialogue::loc_key;

pub(super) fn check_choice(ctx: &mut CheckCtx, choice: &AstChoice) -> TypedExpr {
    let span = choice.span;
    let kind = match &choice.kind {
        Some(kind) => ctx.resolve_ast_type(kind),
        None => core_struct(ctx, "writ::Choice"),
    };
    let target = match ctx.is_error(kind) {
        true => None,
        false => find_option(ctx, kind, span),
    };
    let Some((option, body_ty)) = target else {
        return TypedExpr::Error {
            ty: ctx.interner.error(),
            span,
        };
    };

    let fields = fields_of(ctx, kind);
    let mut given = check_args(ctx, &choice.args, &fields, &["options"], &choice.dialogue);
    let fields = fields_of(ctx, option);
    let mut options = Vec::with_capacity(choice.options.len());
    for one in &choice.options {
        let label = check_text(ctx, &one.label, &choice.dialogue);
        let args = check_args(
            ctx,
            &one.args,
            &fields,
            &["label", "body"],
            &choice.dialogue,
        );
        let next = match *ctx.interner.kind(body_ty) {
            TyKind::Func { ret, .. } => ret,
            _ => ctx.interner.error(),
        };
        let body = check_lambda_body(ctx, vec![], next, Blocks::Lines, &one.body, one.span);
        let mut given = vec![
            filled("label", one.label.span, label),
            filled("body", one.span, body),
        ];
        given.extend(args);
        options.push(make(ctx, option, given, one.span));
    }
    let options = TypedExpr::ArrayLit {
        ty: ctx.interner.array(option),
        span,
        elements: options,
    };
    given.push(filled("options", span, options));
    make(ctx, kind, given, span)
}

fn filled(name: &str, name_span: SimpleSpan, value: TypedExpr) -> Given {
    Given {
        name: name.to_string(),
        name_span,
        value,
    }
}

fn make(ctx: &mut CheckCtx, ty: Ty, given: Vec<Given>, span: SimpleSpan) -> TypedExpr {
    match construction_target(ctx, ty, span) {
        Some(target) => construct(ctx, ty, target, given, span),
        None => TypedExpr::Error {
            ty: ctx.interner.error(),
            span,
        },
    }
}

fn core_struct(ctx: &mut CheckCtx, name: &str) -> Ty {
    let def_id = ctx.def_map.get(name);
    let def_id = def_id.expect("writ-runtime has the types of a choice");
    ctx.interner.intern(TyKind::Struct(def_id))
}

fn fields_of(ctx: &mut CheckCtx, ty: Ty) -> Vec<FieldSig> {
    let (TyKind::Struct(def_id) | TyKind::Class(def_id)) = *ctx.interner.kind(ty) else {
        return Vec::new();
    };
    let fields = ctx.type_env.struct_fields.get(&def_id);
    let mut fields = fields.cloned().unwrap_or_default();
    if let Some(args) = ctx.interner.generic_args(ty).map(<[_]>::to_vec) {
        for field in &mut fields {
            field.ty = super::super::infer::substitute(field.ty, &args, &mut ctx.interner);
        }
    }
    fields
}

/// The type of the options of a kind, and the type of their `body`. For a type that is no
/// kind it is an error (spec 1.14.4.2).
fn find_option(ctx: &mut CheckCtx, kind: Ty, span: SimpleSpan) -> Option<(Ty, Ty)> {
    let text = core_struct(ctx, "writ::Text");
    let void = ctx.interner.void();
    let next = ctx.interner.func(vec![], void);
    let next = ctx.interner.option(next);
    let body = ctx.interner.func(vec![], next);

    let is_object = |ctx: &CheckCtx, ty: Ty| {
        matches!(ctx.interner.kind(ty), TyKind::Struct(_) | TyKind::Class(_))
    };
    let reason = 'found: {
        if !is_object(ctx, kind) {
            break 'found "it is neither a struct nor a class".to_string();
        }
        let contract = ctx.def_map.get("writ::ChoiceKind")?;
        let contract = ctx.interner.contract(contract);
        if !operators::satisfies(ctx, kind, contract) {
            break 'found "it does not implement `ChoiceKind`".to_string();
        }
        let fields = fields_of(ctx, kind);
        let options = fields.iter().find(|field| field.name == "options");
        let option = options.and_then(|options| match *ctx.interner.kind(options.ty) {
            TyKind::Array(option) => Some(option),
            _ => None,
        });
        let Some(option) = option.filter(|option| is_object(ctx, *option)) else {
            break 'found "it has no field `options` with an array of structs or classes".into();
        };
        let fields = fields_of(ctx, option);
        let wrong = [("label", text), ("body", body)];
        let wrong = wrong.into_iter().find(|(name, ty)| {
            let mut fields = fields.iter();
            !fields.any(|field| field.name == *name && field.ty == *ty)
        });
        let Some((name, ty)) = wrong else {
            return Some((option, body));
        };
        let (option, ty) = (ctx.display_ty(option), ctx.display_ty(ty));
        format!("its option `{option}` has no field `{name}: {ty}`")
    };
    ctx.emit_error(TypeError::NoChoiceKind {
        kind: ctx.display_ty(kind),
        reason,
        span,
        file: ctx.current_file,
    });
    None
}

/// Check the values in parentheses.
fn check_args(
    ctx: &mut CheckCtx,
    args: &[AstChoiceArg],
    fields: &[FieldSig],
    filled: &[&str],
    dialogue: &str,
) -> Vec<Given> {
    let text = core_struct(ctx, "writ::Text");
    let mut given = Vec::with_capacity(args.len());
    for arg in args {
        if filled.contains(&arg.name.as_str()) {
            ctx.emit_error(TypeError::FilledByChoice {
                field: arg.name.clone(),
                span: arg.name_span,
                file: ctx.current_file,
            });
            continue;
        }
        let field = fields.iter().find(|field| field.name == arg.name);
        let value = match &arg.value {
            AstChoiceValue::Code(value) => check_expr(ctx, value),
            AstChoiceValue::Text(value) if field.is_some_and(|field| field.ty == text) => {
                check_text(ctx, value, dialogue)
            }
            AstChoiceValue::Text(value) => {
                if let (Some((_, span)), Some(_)) = (&value.key, field) {
                    ctx.emit_error(TypeError::KeyWithoutText {
                        field: arg.name.clone(),
                        span: *span,
                        file: ctx.current_file,
                    });
                }
                string(ctx, &value.value, value.span)
            }
        };
        given.push(Given {
            name: arg.name.clone(),
            name_span: arg.name_span,
            value,
        });
    }
    given
}

/// A text for the player, with its localization key.
fn check_text(ctx: &mut CheckCtx, text: &AstChoiceText, dialogue: &str) -> TypedExpr {
    let key = match &text.key {
        Some((key, _)) => key.clone(),
        None => {
            let count = ctx.choice_texts.entry(text.raw.clone()).or_insert(0);
            let index = *count;
            *count += 1;
            loc_key(&ctx.current_namespace, dialogue, "", &text.raw, index)
        }
    };
    let ty = core_struct(ctx, "writ::Text");
    let key = filled("key", text.span, string(ctx, &key, text.span));
    let words = filled("text", text.span, string(ctx, &text.value, text.span));
    make(ctx, ty, vec![key, words], text.span)
}

fn string(ctx: &mut CheckCtx, value: &str, span: SimpleSpan) -> TypedExpr {
    TypedExpr::Literal {
        ty: ctx.interner.string_ty(),
        span,
        value: TypedLiteral::String(value.to_string()),
    }
}
