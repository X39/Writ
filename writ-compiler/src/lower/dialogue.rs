//! Dialogue lowering: transforms a `DlgDecl` CST node into an `AstFnDecl`.
//!
//! ## SPLIT-10 review (Phase 63)
//!
//! Reviewed for split opportunities at 858 lines. Conclusion: no split.
//! The file implements a single cohesive operation: lowering a `DlgDecl` CST node
//! into an `AstFnDecl`. All internal sections (speaker collection, line lowering,
//! loc-key computation, text lowering, choice lowering, control flow, transition)
//! share `DlgLowerState` and participate in a single-pass transformation. Splitting
//! would create artificial file boundaries in what is a tightly-coupled algorithmic
//! pipeline.

use super::{lower_attrs, lower_param, lower_vis};
use crate::ast::decl::{AstAttributeArg, AstFnDecl, AstFnParam};
use crate::ast::expr::{
    AstArg, AstChoice, AstChoiceArg, AstChoiceOption, AstChoiceText, AstChoiceValue, AstExpr,
    AstMatchArm, AstPattern,
};
use crate::ast::stmt::AstStmt;
use crate::ast::types::AstType;
use crate::lower::context::{LoweringContext, SpeakerScope};
use crate::lower::error::LoweringError;
use crate::lower::expr::{lower_expr, lower_pattern};
use crate::lower::fmt_string::lower_fmt_string;
use crate::lower::optional::lower_type;
use crate::lower::stmt::lower_stmt;
use chumsky::span::SimpleSpan;
use std::collections::HashMap;
use writ_parser::cst::{
    DlgChoice, DlgChoiceArg, DlgDecl, DlgElse, DlgEscape, DlgIf, DlgLine, DlgMatch, DlgTextSegment,
    DlgTransition, Expr, Pattern, Spanned, Stmt, StringSegment,
};

// =========================================================
// Private state for a single dlg lowering session
// =========================================================

struct DlgLowerState {
    dlg_name: String,
    namespace: String,
    /// The parameters and local variables that can speak here, the newest last.
    locals: Vec<String>,
    /// The singletons that speak anywhere, with the first place of each.
    singletons: Vec<(String, SimpleSpan)>,
    /// Maps (namespace, method, speaker, content) → occurrence count
    occurrence_tracker: HashMap<(String, String, String, String), u32>,
    /// Maps manual #key string → span of first occurrence
    manual_keys: HashMap<String, SimpleSpan>,
    /// Whether the lines stand in an option of a choice.
    in_option: bool,
}

// =========================================================
// Public entry point
// =========================================================

/// Lowers a CST `DlgDecl` to an `AstFnDecl`.
///
/// The transformation:
///   dlg name(params) { body }
///   → fn name(params) { hoisted_entity_lets + lowered_body }
///
/// Speaker resolution uses three tiers:
/// 1. Params and local variables in scope: passed directly as identifiers
/// 2. Singletons: hoisted as `let _name = Entity.getOrCreate<Name>()` at function top
/// 3. TextLine with no active speaker: emits `UnknownSpeaker` error
///
/// Localization keys are 8-char hex FNV-1a 32-bit hashes. Manual `#key` overrides
/// replace auto-generated keys; duplicates within a dlg block emit `DuplicateLocKey`.
pub(crate) fn lower_dialogue(
    dlg: DlgDecl<'_>,
    dlg_span: SimpleSpan,
    ctx: &mut LoweringContext,
) -> AstFnDecl {
    let dlg_name = dlg.name.0.to_string();

    // Lower attributes from CST to AST.
    let attrs = lower_attrs(dlg.attrs, ctx);

    // Detect [Locale("tag")] and suffix the function name to avoid resolver
    // duplicate-name collisions. The $ character is not valid in user-written
    // Writ identifiers, so greet$ja cannot collide with user-defined names.
    let locale_tag = attrs.iter().find_map(|a| {
        if a.name != "Locale" {
            return None;
        }
        a.args.iter().find_map(|arg| {
            if let AstAttributeArg::Positional(AstExpr::StringLit { value, .. }) = arg {
                Some(value.clone())
            } else {
                None
            }
        })
    });
    let dlg_name_final = if let Some(ref tag) = locale_tag {
        format!("{}${}", dlg_name, tag)
    } else {
        dlg_name.clone()
    };

    // Lower params (dialogue params are always regular, not self)
    let params = dlg
        .params
        .unwrap_or_default()
        .into_iter()
        .map(|(p, ps)| {
            let lowered = lower_param(p, ps);
            AstFnParam::Regular(lowered)
        })
        .collect::<Vec<_>>();

    // Collect param names for Tier 1 speaker lookup
    let locals: Vec<String> = params
        .iter()
        .filter_map(|p| match p {
            AstFnParam::Regular(param) => Some(param.name.clone()),
            AstFnParam::SelfParam { .. } => None,
        })
        .collect();

    // Initialize lowering state
    let mut state = DlgLowerState {
        dlg_name: dlg_name.clone(),
        namespace: ctx.current_namespace(),
        locals,
        singletons: Vec::new(),
        occurrence_tracker: HashMap::new(),
        manual_keys: HashMap::new(),
        in_option: false,
    };

    // Save speaker stack depth before lowering body
    let speaker_depth = ctx.speaker_stack_depth();

    // Lower the dialogue body
    let body_stmts = lower_dlg_lines(&dlg.body, &mut state, ctx);

    // Drain any speaker scopes pushed during body lowering —
    // prevents SpeakerTag leaks across sequential dlg items in the same lower() call
    while ctx.speaker_stack_depth() > speaker_depth {
        ctx.pop_speaker();
    }

    // Generate hoisted let-bindings for singleton entities
    let mut hoisted_stmts: Vec<AstStmt> = state
        .singletons
        .iter()
        .map(|(speaker_name, speaker_span)| {
            let span = *speaker_span;
            AstStmt::Let {
                mutable: false,
                name: format!("_{}", speaker_name.to_lowercase()),
                name_span: span,
                ty: None,
                value: AstExpr::GenericCall {
                    callee: Box::new(AstExpr::MemberAccess {
                        object: Box::new(AstExpr::Ident {
                            name: "Entity".to_string(),
                            span,
                        }),
                        field: "getOrCreate".to_string(),
                        field_span: span,
                        span,
                    }),
                    type_args: vec![AstType::Named {
                        name: speaker_name.clone(),
                        span,
                    }],
                    args: vec![],
                    span,
                },
                span,
            }
        })
        .collect();

    // Combine hoisted + body
    hoisted_stmts.extend(body_stmts);

    AstFnDecl {
        attrs,
        vis: lower_vis(dlg.vis),
        name: dlg_name_final,
        name_span: dlg.name.1,
        generics: vec![],
        params,
        return_type: None,
        body: hoisted_stmts,
        span: dlg_span,
        is_dialogue: true,
    }
}

// =========================================================
// Private: lower_dlg_lines
// =========================================================

fn lower_dlg_lines(
    lines: &[Spanned<DlgLine<'_>>],
    state: &mut DlgLowerState,
    ctx: &mut LoweringContext,
) -> Vec<AstStmt> {
    let len = lines.len();
    let mut stmts = Vec::new();
    // What the lines declare is known only to the lines after it, up to the end of
    // the block.
    let outer_locals = state.locals.len();

    for (i, (line, line_span)) in lines.iter().enumerate() {
        let line_span = *line_span;
        match line {
            DlgLine::SpeakerLine {
                speaker: (speaker_name, speaker_span),
                text,
                loc_key,
            } => {
                let speaker_ref = resolve_speaker(speaker_name, *speaker_span, state);
                let raw = raw_text_content(text);
                let fallback = lower_dlg_text(text.clone(), line_span, ctx);

                let expr = if loc_key.is_some() {
                    // Manual #key present -> say_localized
                    let key =
                        compute_or_use_loc_key(*loc_key, speaker_name, &raw, line_span, state, ctx);
                    make_say_localized(speaker_ref, key, fallback, line_span)
                } else {
                    // No #key -> say() (auto FNV key is for CSV tooling only)
                    // Still compute key for occurrence tracking
                    let _csv_key =
                        compute_or_use_loc_key(None, speaker_name, &raw, line_span, state, ctx);
                    make_say(speaker_ref, fallback, line_span)
                };

                stmts.push(AstStmt::Expr {
                    expr,
                    span: line_span,
                });
            }

            DlgLine::SpeakerTag((speaker_name, speaker_span)) => {
                ctx.push_speaker(SpeakerScope {
                    name: speaker_name.to_string(),
                    span: *speaker_span,
                });
                // No statement emitted, but a singleton is made even if it stays silent.
                resolve_speaker(speaker_name, *speaker_span, state);
            }

            DlgLine::TextLine { text, loc_key } => {
                let (speaker_ref, speaker_name_str) = if let Some(scope) = ctx.current_speaker() {
                    let name = scope.name.clone();
                    let span = scope.span;
                    let sp_ref = resolve_speaker(&name, span, state);
                    (sp_ref, name)
                } else {
                    ctx.emit_error(LoweringError::UnknownSpeaker {
                        name: String::new(),
                        span: line_span,
                    });
                    (AstExpr::Error { span: line_span }, String::new())
                };
                let raw = raw_text_content(text);
                let fallback = lower_dlg_text(text.clone(), line_span, ctx);

                let expr = if loc_key.is_some() {
                    // Manual #key present -> say_localized
                    let key = compute_or_use_loc_key(
                        *loc_key,
                        &speaker_name_str,
                        &raw,
                        line_span,
                        state,
                        ctx,
                    );
                    make_say_localized(speaker_ref, key, fallback, line_span)
                } else {
                    // No #key -> say() (auto FNV key is for CSV tooling only)
                    let _csv_key = compute_or_use_loc_key(
                        None,
                        &speaker_name_str,
                        &raw,
                        line_span,
                        state,
                        ctx,
                    );
                    make_say(speaker_ref, fallback, line_span)
                };

                stmts.push(AstStmt::Expr {
                    expr,
                    span: line_span,
                });
            }

            DlgLine::CodeEscape((escape, _escape_span)) => match escape {
                DlgEscape::Statement(stmt) => {
                    declare_local(&stmt.0, state);
                    stmts.push(lower_stmt(*stmt.clone(), ctx));
                }
                DlgEscape::Block(stmts_cst) => {
                    for s in stmts_cst {
                        declare_local(&s.0, state);
                        stmts.push(lower_stmt(s.clone(), ctx));
                    }
                }
            },

            DlgLine::Choice((choice, choice_span)) => {
                stmts.push(lower_choice(choice.clone(), *choice_span, state, ctx));
            }

            DlgLine::If((dlg_if, if_span)) => {
                stmts.push(lower_dlg_if(dlg_if.clone(), *if_span, state, ctx));
            }

            DlgLine::Match((dlg_match, match_span)) => {
                stmts.push(lower_dlg_match(dlg_match.clone(), *match_span, state, ctx));
            }

            DlgLine::Transition((trans, trans_span)) => {
                // Non-terminal check: transition must be last in its block
                if i < len - 1 {
                    ctx.emit_error(LoweringError::NonTerminalTransition { span: *trans_span });
                }
                stmts.push(lower_transition(trans.clone(), *trans_span, state, ctx));
            }
        }
    }

    state.locals.truncate(outer_locals);
    stmts
}

/// Remember a variable that code in a dialogue declares.
fn declare_local(stmt: &Stmt<'_>, state: &mut DlgLowerState) {
    if let Stmt::Let {
        name: (name, _), ..
    } = stmt
    {
        state.locals.push(name.to_string());
    }
}

/// Remember the variables that a pattern binds.
fn declare_bindings(pattern: &Pattern<'_>, state: &mut DlgLowerState) {
    match pattern {
        Pattern::Variable(name) => state.locals.push(name.to_string()),
        Pattern::EnumDestructure(_, patterns) | Pattern::Or(patterns) => {
            for (pattern, _) in patterns {
                declare_bindings(pattern, state);
            }
        }
        Pattern::VariantFields(_, fields, _) => {
            for ((name, _), pattern) in fields {
                match pattern {
                    Some((pattern, _)) => declare_bindings(pattern, state),
                    None => state.locals.push(name.to_string()),
                }
            }
        }
        Pattern::Literal(_) | Pattern::Wildcard | Pattern::Range(..) | Pattern::Rest => {}
    }
}

// =========================================================
// Private: resolve_speaker
// =========================================================

fn resolve_speaker(
    speaker_name: &str,
    speaker_span: SimpleSpan,
    state: &mut DlgLowerState,
) -> AstExpr {
    if state.locals.iter().any(|name| name == speaker_name) {
        // Tier 1: direct reference to a param or a local variable
        AstExpr::Ident {
            name: speaker_name.to_string(),
            span: speaker_span,
        }
    } else {
        // Tier 2: singleton entity — reference hoisted let-binding
        if !state
            .singletons
            .iter()
            .any(|(name, _)| name == speaker_name)
        {
            let singleton = (speaker_name.to_string(), speaker_span);
            state.singletons.push(singleton);
        }
        AstExpr::Ident {
            name: format!("_{}", speaker_name.to_lowercase()),
            span: speaker_span,
        }
    }
}

// =========================================================
// Private: compute_or_use_loc_key
// =========================================================

fn compute_or_use_loc_key(
    manual_key: Option<Spanned<&str>>,
    speaker_name: &str,
    raw_content: &str,
    _line_span: SimpleSpan,
    state: &mut DlgLowerState,
    ctx: &mut LoweringContext,
) -> String {
    if let Some((key_str, key_span)) = manual_key {
        use_manual_key(key_str, key_span, state, ctx);
        key_str.to_string()
    } else {
        // Auto-generate FNV-1a key
        let occurrence_key = (
            state.namespace.clone(),
            state.dlg_name.clone(),
            speaker_name.to_string(),
            raw_content.to_string(),
        );
        let occurrence_index = state.occurrence_tracker.entry(occurrence_key).or_insert(0);
        let idx = *occurrence_index;
        *occurrence_index += 1;

        loc_key(
            &state.namespace,
            &state.dlg_name,
            speaker_name,
            raw_content,
            idx,
        )
    }
}

/// Remember a key that the script gives. It must be the only one with this name.
fn use_manual_key(
    key: &str,
    span: SimpleSpan,
    state: &mut DlgLowerState,
    ctx: &mut LoweringContext,
) {
    if let Some(&first_span) = state.manual_keys.get(key) {
        ctx.emit_error(LoweringError::DuplicateLocKey {
            key: key.to_string(),
            first_span,
            second_span: span,
        });
    } else {
        state.manual_keys.insert(key.to_string(), span);
    }
}

/// The localization key of a text without one of its own: the `index` counts equal texts of
/// a speaker in the dialogue. Texts of a choice have no speaker.
pub(crate) fn loc_key(
    namespace: &str,
    dialogue: &str,
    speaker: &str,
    content: &str,
    index: u32,
) -> String {
    fnv1a_32(&format!(
        "{namespace}\0{dialogue}\0{speaker}\0{content}\0{index}"
    ))
}

// =========================================================
// Private: fnv1a_32
// =========================================================

/// Computes FNV-1a 32-bit hash, returns 8-char lowercase hex string.
/// Per spec section 25.2.2 — exact algorithm mandated.
fn fnv1a_32(input: &str) -> String {
    const OFFSET_BASIS: u32 = 0x811c9dc5;
    const PRIME: u32 = 0x01000193;
    let mut hash: u32 = OFFSET_BASIS;
    for &byte in input.as_bytes() {
        hash ^= byte as u32;
        hash = hash.wrapping_mul(PRIME);
    }
    format!("{:08x}", hash)
}

// =========================================================
// Private: raw_text_content
// =========================================================

/// Concatenates text segments with interpolation slot identities preserved.
/// E.g., `{name}` stays `{name}`, `{player.name}` stays `{player.name}`.
/// Used for FNV-1a key computation and localization content strings.
fn raw_text_content(segments: &[Spanned<DlgTextSegment<'_>>]) -> String {
    let mut out = String::new();
    for (seg, _) in segments {
        match seg {
            DlgTextSegment::Text(s) => out.push_str(s),
            DlgTextSegment::Expr(inner) => {
                out.push('{');
                out.push_str(&expr_to_slot_text(inner));
                out.push('}');
            }
        }
    }
    out
}

/// Reconstruct a textual representation of a CST expression for localization slot content.
/// Preserves interpolation slot identities: `{name}` -> "name", `{player.name}` -> "player.name".
fn expr_to_slot_text(expr: &Spanned<writ_parser::cst::Expr<'_>>) -> String {
    use writ_parser::cst::Expr;
    match &expr.0 {
        Expr::Ident(name) => name.to_string(),
        Expr::MemberAccess(object, (field, _field_span)) => {
            format!("{}.{}", expr_to_slot_text(object), field)
        }
        Expr::Call(callee, _args) => {
            format!("{}(..)", expr_to_slot_text(callee))
        }
        // For other expression types, use a span-based representation for uniqueness
        _ => format!("expr@{}..{}", expr.1.start, expr.1.end),
    }
}

// =========================================================
// Private: lower_dlg_text
// =========================================================

/// Lowers dialogue text segments to a left-associative Add chain.
/// Delegates to `lower_fmt_string` after converting DlgTextSegment -> StringSegment.
/// Both segment types are structurally identical (Text/Expr variants with the same inner types).
fn lower_dlg_text(
    segments: Vec<Spanned<DlgTextSegment<'_>>>,
    outer_span: SimpleSpan,
    ctx: &mut LoweringContext,
) -> AstExpr {
    let string_segments: Vec<Spanned<StringSegment<'_>>> = segments
        .into_iter()
        .map(|(seg, span)| {
            let converted = match seg {
                DlgTextSegment::Text(s) => StringSegment::Text(s),
                DlgTextSegment::Expr(e) => StringSegment::Expr(e),
            };
            (converted, span)
        })
        .collect();
    lower_fmt_string(string_segments, outer_span, false, ctx)
}

// =========================================================
// Private: make_say / make_say_localized
// =========================================================

/// Emits `say(speaker, text)` — used when no manual #key is present.
fn make_say(speaker_ref: AstExpr, text: AstExpr, span: SimpleSpan) -> AstExpr {
    AstExpr::Call {
        callee: Box::new(AstExpr::Ident {
            name: "say".to_string(),
            span,
        }),
        args: vec![
            AstArg {
                name: None,
                value: speaker_ref,
                span,
            },
            AstArg {
                name: None,
                value: text,
                span,
            },
        ],
        span,
    }
}

/// Emits `say_localized(speaker, key, fallback)` — used when manual #key is present.
fn make_say_localized(
    speaker_ref: AstExpr,
    loc_key: String,
    fallback: AstExpr,
    span: SimpleSpan,
) -> AstExpr {
    AstExpr::Call {
        callee: Box::new(AstExpr::Ident {
            name: "say_localized".to_string(),
            span,
        }),
        args: vec![
            AstArg {
                name: None,
                value: speaker_ref,
                span,
            },
            AstArg {
                name: None,
                value: AstExpr::StringLit {
                    value: loc_key,
                    span,
                },
                span,
            },
            AstArg {
                name: None,
                value: fallback,
                span,
            },
        ],
        span,
    }
}

// =========================================================
// Private: lower_choice
// =========================================================

/// Make the value of the choice, run it, and go to the dialogue that it gives back:
///
///   let mut $choice = <choice>;
///   if let Option::Some($next) = $choice.run() { $next(); return; }
///
/// In an option of another choice, the option gives it on: `return Option::Some($next);`.
fn lower_choice(
    choice: DlgChoice<'_>,
    span: SimpleSpan,
    state: &mut DlgLowerState,
    ctx: &mut LoweringContext,
) -> AstStmt {
    let kind = choice.kind.map(lower_type);
    let args = lower_choice_args(choice.args, state, ctx);
    let mut options = Vec::with_capacity(choice.arms.len());
    for (arm, arm_span) in choice.arms {
        let label = lower_choice_text(arm.label, arm.loc_key, state, ctx);
        let args = lower_choice_args(arm.args, state, ctx);

        // What the option sets ends with it.
        let depth = ctx.speaker_stack_depth();
        let around = std::mem::replace(&mut state.in_option, true);
        let mut body = lower_dlg_lines(&arm.body, state, ctx);
        state.in_option = around;
        while ctx.speaker_stack_depth() > depth {
            ctx.pop_speaker();
        }
        if !matches!(body.last(), Some(AstStmt::Return { .. })) {
            body.push(AstStmt::Return {
                value: Some(option_none(arm_span)),
                span: arm_span,
            });
        }
        options.push(AstChoiceOption {
            label,
            args,
            body,
            span: arm_span,
        });
    }
    let choice = AstExpr::Choice(Box::new(AstChoice {
        kind,
        args,
        options,
        dialogue: state.dlg_name.clone(),
        span,
    }));

    let name = |name: &str| AstExpr::Ident {
        name: name.to_string(),
        span,
    };
    let call = |callee: AstExpr| AstExpr::Call {
        callee: Box::new(callee),
        args: vec![],
        span,
    };
    let run = call(AstExpr::MemberAccess {
        object: Box::new(name("$choice")),
        field: "run".to_string(),
        field_span: span,
        span,
    });
    let go_on = if state.in_option {
        vec![AstStmt::Return {
            value: Some(option_some(name("$next"), span)),
            span,
        }]
    } else {
        let next = AstStmt::Expr {
            expr: call(name("$next")),
            span,
        };
        vec![next, AstStmt::Return { value: None, span }]
    };
    let next = AstPattern::Variable {
        name: "$next".to_string(),
        span,
    };
    let if_next = AstExpr::IfLet {
        pattern: Box::new(AstPattern::EnumDestructure {
            path: vec!["Option".to_string(), "Some".to_string()],
            fields: vec![next],
            span,
        }),
        value: Box::new(run),
        then_block: go_on,
        else_block: None,
        span,
    };
    let stmts = vec![
        AstStmt::Let {
            mutable: true,
            name: "$choice".to_string(),
            name_span: span,
            ty: None,
            value: choice,
            span,
        },
        AstStmt::Expr {
            expr: if_next,
            span,
        },
    ];
    AstStmt::Expr {
        expr: AstExpr::Block { stmts, span },
        span,
    }
}

fn lower_choice_args(
    args: Vec<Spanned<DlgChoiceArg<'_>>>,
    state: &mut DlgLowerState,
    ctx: &mut LoweringContext,
) -> Vec<AstChoiceArg> {
    let args = args.into_iter().map(|(arg, _)| AstChoiceArg {
        name: arg.name.0.to_string(),
        name_span: arg.name.1,
        value: match arg.value {
            (Expr::StringLit(text), span) => {
                let text = lower_choice_text((text, span), arg.loc_key, state, ctx);
                AstChoiceValue::Text(text)
            }
            value => AstChoiceValue::Code(lower_expr(value, ctx)),
        },
    });
    args.collect()
}

fn lower_choice_text(
    (raw, span): Spanned<&str>,
    key: Option<Spanned<&str>>,
    state: &mut DlgLowerState,
    ctx: &mut LoweringContext,
) -> AstChoiceText {
    if let Some((key, span)) = key {
        use_manual_key(key, span, state, ctx);
    }
    let AstExpr::StringLit { value, .. } = lower_expr((Expr::StringLit(raw), span), ctx) else {
        unreachable!("string literal lowering must produce a string literal")
    };
    AstChoiceText {
        value,
        raw: raw.to_string(),
        key: key.map(|(key, span)| (key.to_string(), span)),
        span,
    }
}

fn option_none(span: SimpleSpan) -> AstExpr {
    AstExpr::Path {
        segments: vec!["Option".to_string(), "None".to_string()],
        span,
    }
}

fn option_some(value: AstExpr, span: SimpleSpan) -> AstExpr {
    AstExpr::Call {
        callee: Box::new(AstExpr::Path {
            segments: vec!["Option".to_string(), "Some".to_string()],
            span,
        }),
        args: vec![AstArg {
            name: None,
            value,
            span,
        }],
        span,
    }
}

// =========================================================
// Private: lower_dlg_if
// =========================================================

fn lower_dlg_if(
    dlg_if: DlgIf<'_>,
    if_span: SimpleSpan,
    state: &mut DlgLowerState,
    ctx: &mut LoweringContext,
) -> AstStmt {
    let condition = lower_expr(*dlg_if.condition, ctx);

    // Save speaker scope before then-block (DLG-05)
    let depth = ctx.speaker_stack_depth();
    let then_block = lower_dlg_lines(&dlg_if.then_block, state, ctx);
    // Restore speaker scope after then-block
    while ctx.speaker_stack_depth() > depth {
        ctx.pop_speaker();
    }

    let else_block = lower_dlg_else(dlg_if.else_block, state, ctx);

    AstStmt::Expr {
        expr: AstExpr::If {
            condition: Box::new(condition),
            then_block,
            else_block,
            span: if_span,
        },
        span: if_span,
    }
}

fn lower_dlg_else<'src>(
    else_block: Option<Box<Spanned<DlgElse<'src>>>>,
    state: &mut DlgLowerState,
    ctx: &mut LoweringContext,
) -> Option<Box<AstExpr>> {
    match else_block {
        None => None,
        Some(boxed) => {
            let (dlg_else, else_span) = *boxed;
            match dlg_else {
                DlgElse::ElseIf(elif) => {
                    // ElseIf recurses into lower_dlg_if which handles its own scope isolation
                    let elif_stmt = lower_dlg_if(elif, else_span, state, ctx);
                    Some(Box::new(AstExpr::Block {
                        stmts: vec![elif_stmt],
                        span: else_span,
                    }))
                }
                DlgElse::Else(lines) => {
                    // Save/restore speaker scope for else block (DLG-05)
                    let depth = ctx.speaker_stack_depth();
                    let stmts = lower_dlg_lines(&lines, state, ctx);
                    while ctx.speaker_stack_depth() > depth {
                        ctx.pop_speaker();
                    }
                    Some(Box::new(AstExpr::Block {
                        stmts,
                        span: else_span,
                    }))
                }
            }
        }
    }
}

// =========================================================
// Private: lower_dlg_match
// =========================================================

fn lower_dlg_match(
    dlg_match: DlgMatch<'_>,
    match_span: SimpleSpan,
    state: &mut DlgLowerState,
    ctx: &mut LoweringContext,
) -> AstStmt {
    let scrutinee = lower_expr(*dlg_match.scrutinee, ctx);
    let arms = dlg_match
        .arms
        .into_iter()
        .map(|(arm, arm_span)| {
            // Save speaker scope before each arm (DLG-05)
            let depth = ctx.speaker_stack_depth();
            let outer_locals = state.locals.len();
            declare_bindings(&arm.pattern.0, state);
            let body = lower_dlg_lines(&arm.body, state, ctx);
            state.locals.truncate(outer_locals);
            // Restore speaker scope after each arm
            while ctx.speaker_stack_depth() > depth {
                ctx.pop_speaker();
            }
            AstMatchArm {
                pattern: lower_pattern(arm.pattern, ctx),
                body,
                span: arm_span,
            }
        })
        .collect();

    AstStmt::Expr {
        expr: AstExpr::Match {
            scrutinee: Box::new(scrutinee),
            arms,
            span: match_span,
        },
        span: match_span,
    }
}

// =========================================================
// Private: lower_transition
// =========================================================

fn lower_transition(
    trans: DlgTransition<'_>,
    trans_span: SimpleSpan,
    state: &DlgLowerState,
    ctx: &mut LoweringContext,
) -> AstStmt {
    let args = trans
        .args
        .unwrap_or_default()
        .into_iter()
        .map(|e| AstArg {
            name: None,
            value: lower_expr(e, ctx),
            span: trans_span,
        })
        .collect();

    let transition = AstStmt::Transition {
        call: AstExpr::Call {
            callee: Box::new(AstExpr::Ident {
                name: trans.target.0.to_string(),
                span: trans.target.1,
            }),
            args,
            span: trans_span,
        },
        span: trans_span,
    };
    if !state.in_option {
        return transition;
    }
    // The whole dialogue ends, so the option gives back where it goes on.
    let next = AstExpr::Lambda {
        params: vec![],
        return_type: None,
        body: vec![transition],
        span: trans_span,
    };
    AstStmt::Return {
        value: Some(option_some(next, trans_span)),
        span: trans_span,
    }
}
