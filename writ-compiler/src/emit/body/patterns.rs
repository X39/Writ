//! Emission of `match`, and of what is made of it: `if let`, `?`, `!` and `try`.
//!
//! - A match on the variants of an enum: GET_TAG and SWITCH.
//! - Everything else: the patterns are tried one after the other.

use writ_module::instruction::Instruction;

use crate::check::copies::is_force_unwrap;
use crate::check::ir::{TypedArm, TypedExpr, TypedLiteral, TypedPattern};
use crate::check::ty::{Ty, TyKind};

use super::BodyEmitter;
use super::expr::emit_expr;
use super::labels::Label;
use super::stmt::emit_own;

const INT: Ty = Ty(0);
const FLOAT: Ty = Ty(1);
const BOOL: Ty = Ty(2);
const STRING: Ty = Ty(3);

/// Emit code for a TypedExpr::Match. Returns the register with its value.
pub fn emit_match(emitter: &mut BodyEmitter<'_>, expr: &TypedExpr) -> u16 {
    let TypedExpr::Match {
        ty,
        scrutinee,
        arms,
        ..
    } = expr
    else {
        panic!("emit_match called on non-Match expression");
    };

    // A name for the whole value is a variable of its own.
    let named = |arm: &TypedArm| matches!(arm.pattern, TypedPattern::Variable { .. });
    let r_scrutinee = if arms.iter().any(named) {
        emit_own(emitter, scrutinee, false)
    } else {
        emit_expr(emitter, scrutinee)
    };
    let scrutinee_ty = emitter.interner.resolve_infer(scrutinee.ty());
    match emitter.interner.kind(scrutinee_ty) {
        TyKind::Enum(_) if arms.iter().all(|arm| asks_only_for_variant(&arm.pattern)) => {
            emit_switch(emitter, *ty, r_scrutinee, arms)
        }
        TyKind::Option(_) if is_option_force_unwrap(arms) => {
            emit_force_unwrap(emitter, *ty, r_scrutinee, arms)
        }
        _ => emit_one_by_one(emitter, *ty, r_scrutinee, arms),
    }
}

/// Whether the tag alone decides if a pattern for an enum matches.
fn asks_only_for_variant(pattern: &TypedPattern) -> bool {
    match pattern {
        TypedPattern::Wildcard { .. } | TypedPattern::Variable { .. } => true,
        TypedPattern::EnumVariant { bindings, .. } => bindings.iter().all(|one| {
            matches!(
                one,
                TypedPattern::Wildcard { .. } | TypedPattern::Variable { .. }
            )
        }),
        TypedPattern::Or { patterns, .. } => {
            pattern.names().is_empty() && patterns.iter().all(asks_only_for_variant)
        }
        TypedPattern::Literal { .. } | TypedPattern::Range { .. } => false,
    }
}

/// Whether such a pattern matches a variant. No tag stands for one that no arm names.
fn matches_tag(pattern: &TypedPattern, tag: Option<u16>) -> bool {
    match pattern {
        TypedPattern::EnumVariant { tag: own, .. } => Some(*own) == tag,
        TypedPattern::Or { patterns, .. } => patterns.iter().any(|one| matches_tag(one, tag)),
        _ => true,
    }
}

fn highest_tag(pattern: &TypedPattern) -> Option<u16> {
    match pattern {
        TypedPattern::EnumVariant { tag, .. } => Some(*tag),
        TypedPattern::Or { patterns, .. } => patterns.iter().filter_map(highest_tag).max(),
        _ => None,
    }
}

/// A jump table with one place for each tag.
fn emit_switch(emitter: &mut BodyEmitter<'_>, ty: Ty, r_enum: u16, arms: &[TypedArm]) -> u16 {
    let r_tag = emitter.alloc_reg(INT);
    emitter.emit(Instruction::GetTag {
        r_dst: r_tag,
        r_enum,
    });
    let r_result = emitter.alloc_reg(ty);

    let labels: Vec<_> = arms.iter().map(|_| emitter.new_label()).collect();
    let end = emitter.new_label();
    let label_of = |tag| {
        let arm = arms.iter().position(|arm| matches_tag(&arm.pattern, tag));
        arm.map_or(end, |arm| labels[arm])
    };
    let tags = arms
        .iter()
        .filter_map(|arm| highest_tag(&arm.pattern))
        .max();
    let targets: Vec<_> = (0..tags.map_or(0, |tag| tag + 1))
        .map(|tag| label_of(Some(tag)))
        .collect();

    let switch = emitter.instructions.len();
    emitter.emit(Instruction::Switch {
        r_tag,
        offsets: vec![0; targets.len()],
    });
    // SWITCH goes on with the next instruction for a tag without a place.
    if label_of(None) != end {
        emit_jump(emitter, label_of(None));
    }

    for (arm, label) in arms.iter().zip(&labels) {
        emitter.mark_label_here(*label);
        let names = emitter.locals.clone();
        if let TypedPattern::Variable { .. } = &arm.pattern {
            emit_pattern(emitter, &arm.pattern, r_enum, end);
        }
        if let TypedPattern::EnumVariant { bindings, .. } = &arm.pattern {
            emit_data(emitter, bindings, r_enum, end);
        }
        emit_arm(emitter, arm, r_result);
        emit_jump(emitter, end);
        emitter.locals = names;
    }
    emitter.mark_label_here(end);

    // The label allocator knows only instructions with one target.
    let offset = |label: &Label| {
        let target = emitter.labels.resolve(*label).expect("a marked label");
        (target as i64 - switch as i64) as i32
    };
    let offsets_of_targets = targets.iter().map(offset).collect();
    if let Instruction::Switch { offsets, .. } = &mut emitter.instructions[switch] {
        *offsets = offsets_of_targets;
    }
    r_result
}

/// Try the patterns one after the other.
fn emit_one_by_one(emitter: &mut BodyEmitter<'_>, ty: Ty, r_value: u16, arms: &[TypedArm]) -> u16 {
    let r_result = emitter.alloc_reg(ty);
    let end = emitter.new_label();
    for arm in arms {
        let next = emitter.new_label();
        let names = emitter.locals.clone();
        emit_pattern(emitter, &arm.pattern, r_value, next);
        emit_arm(emitter, arm, r_result);
        emit_jump(emitter, end);
        emitter.locals = names;
        emitter.mark_label_here(next);
    }
    emitter.mark_label_here(end);
    r_result
}

fn emit_arm(emitter: &mut BodyEmitter<'_>, arm: &TypedArm, r_dst: u16) {
    let r_src = emit_expr(emitter, &arm.body);
    emitter.move_into(r_dst, r_src);
}

fn emit_jump(emitter: &mut BodyEmitter<'_>, to: Label) {
    let at = emitter.instructions.len();
    emitter.emit(Instruction::Br { offset: 0 });
    emitter.add_fixup(at, to);
}

/// Go to a label if a register holds this bool.
fn emit_jump_if(emitter: &mut BodyEmitter<'_>, r_cond: u16, is: bool, to: Label) {
    let at = emitter.instructions.len();
    emitter.emit(if is {
        Instruction::BrTrue { r_cond, offset: 0 }
    } else {
        Instruction::BrFalse { r_cond, offset: 0 }
    });
    emitter.add_fixup(at, to);
}

/// Go to `otherwise` if a value does not match, else bind the names of the pattern.
fn emit_pattern(
    emitter: &mut BodyEmitter<'_>,
    pattern: &TypedPattern,
    r_value: u16,
    otherwise: Label,
) {
    match pattern {
        TypedPattern::Wildcard { .. } => {}
        TypedPattern::Variable { name, .. } => {
            emitter.locals.insert(name.clone(), r_value);
        }
        TypedPattern::Literal { value, .. } => {
            let r_literal = emit_literal(emitter, value);
            let r_dst = emitter.alloc_reg(BOOL);
            let (r_a, r_b) = (r_value, r_literal);
            emitter.emit(match value {
                TypedLiteral::Int(_) => Instruction::CmpEqI { r_dst, r_a, r_b },
                TypedLiteral::Float(_) => Instruction::CmpEqF { r_dst, r_a, r_b },
                TypedLiteral::Bool(_) => Instruction::CmpEqB { r_dst, r_a, r_b },
                TypedLiteral::String(_) => Instruction::CmpEqS { r_dst, r_a, r_b },
            });
            emit_jump_if(emitter, r_dst, false, otherwise);
        }
        TypedPattern::Range {
            start,
            end,
            inclusive,
            ..
        } => {
            let r_start = emit_literal(emitter, start);
            let r_below = emit_less(emitter, start, r_value, r_start);
            emit_jump_if(emitter, r_below, true, otherwise);
            let r_end = emit_literal(emitter, end);
            if *inclusive {
                let r_above = emit_less(emitter, end, r_end, r_value);
                emit_jump_if(emitter, r_above, true, otherwise);
            } else {
                let r_below = emit_less(emitter, end, r_value, r_end);
                emit_jump_if(emitter, r_below, false, otherwise);
            }
        }
        TypedPattern::EnumVariant {
            ty, tag, bindings, ..
        } => emit_variant(emitter, *ty, *tag, bindings, r_value, otherwise),
        TypedPattern::Or { patterns, .. } => {
            let names: Vec<_> = pattern
                .names()
                .into_iter()
                .map(|(name, ty)| (name.to_string(), emitter.alloc_reg(ty)))
                .collect();
            let matched = emitter.new_label();
            for (at, one) in patterns.iter().enumerate() {
                let last = at + 1 == patterns.len();
                let next = if last { otherwise } else { emitter.new_label() };
                emit_pattern(emitter, one, r_value, next);
                for (name, r_dst) in &names {
                    let (r_dst, r_src) = (*r_dst, emitter.locals[name]);
                    emitter.emit(Instruction::Mov { r_dst, r_src });
                }
                if !last {
                    emit_jump(emitter, matched);
                    emitter.mark_label_here(next);
                }
            }
            emitter.mark_label_here(matched);
            emitter.locals.extend(names);
        }
    }
}

fn emit_variant(
    emitter: &mut BodyEmitter<'_>,
    ty: Ty,
    tag: u16,
    bindings: &[TypedPattern],
    r_value: u16,
    otherwise: Label,
) {
    let ty = emitter.interner.resolve_infer(ty);
    let kind = emitter.interner.kind(ty).clone();
    if let TyKind::Enum(_) = kind {
        let r_tag = emitter.alloc_reg(INT);
        emitter.emit(Instruction::GetTag {
            r_dst: r_tag,
            r_enum: r_value,
        });
        let r_wanted = emit_literal(emitter, &TypedLiteral::Int(tag.into()));
        let r_dst = emitter.alloc_reg(BOOL);
        emitter.emit(Instruction::CmpEqI {
            r_dst,
            r_a: r_tag,
            r_b: r_wanted,
        });
        emit_jump_if(emitter, r_dst, false, otherwise);
        return emit_data(emitter, bindings, r_value, otherwise);
    }

    // `Option` and `Result` have instructions of their own.
    let r_dst = emitter.alloc_reg(BOOL);
    let is_option = matches!(kind, TyKind::Option(_));
    let first_is = if is_option {
        emitter.emit(Instruction::IsNone {
            r_dst,
            r_opt: r_value,
        });
        tag != 0
    } else {
        emitter.emit(Instruction::IsErr {
            r_dst,
            r_result: r_value,
        });
        tag == 0
    };
    emit_jump_if(emitter, r_dst, first_is, otherwise);
    let Some(binding) = bindings.first() else {
        return;
    };
    if matches!(binding, TypedPattern::Wildcard { .. }) {
        return;
    }
    let r_dst = emitter.alloc_reg(type_of(binding));
    emitter.emit(if is_option {
        Instruction::Unwrap {
            r_dst,
            r_opt: r_value,
        }
    } else if tag == 0 {
        Instruction::UnwrapOk {
            r_dst,
            r_result: r_value,
        }
    } else {
        Instruction::ExtractErr {
            r_dst,
            r_result: r_value,
        }
    });
    emit_pattern(emitter, binding, r_dst, otherwise);
}

/// Match the data of a variant of an enum.
fn emit_data(
    emitter: &mut BodyEmitter<'_>,
    bindings: &[TypedPattern],
    r_enum: u16,
    otherwise: Label,
) {
    for (at, binding) in bindings.iter().enumerate() {
        if matches!(binding, TypedPattern::Wildcard { .. }) {
            continue;
        }
        let r_dst = emitter.alloc_reg(type_of(binding));
        emitter.emit(Instruction::ExtractField {
            r_dst,
            r_enum,
            field_idx: at as u16,
        });
        emit_pattern(emitter, binding, r_dst, otherwise);
    }
}

/// The type of the values that a pattern is for.
fn type_of(pattern: &TypedPattern) -> Ty {
    match pattern {
        TypedPattern::Variable { ty, .. } | TypedPattern::EnumVariant { ty, .. } => *ty,
        TypedPattern::Literal { value, .. } | TypedPattern::Range { start: value, .. } => {
            match value {
                TypedLiteral::Int(_) => INT,
                TypedLiteral::Float(_) => FLOAT,
                TypedLiteral::Bool(_) => BOOL,
                TypedLiteral::String(_) => STRING,
            }
        }
        TypedPattern::Or { patterns, .. } => patterns.first().map_or(INT, type_of),
        TypedPattern::Wildcard { .. } => INT,
    }
}

fn emit_literal(emitter: &mut BodyEmitter<'_>, value: &TypedLiteral) -> u16 {
    let ty = match value {
        TypedLiteral::Int(_) => INT,
        TypedLiteral::Float(_) => FLOAT,
        TypedLiteral::Bool(_) => BOOL,
        TypedLiteral::String(_) => STRING,
    };
    super::expr::emit_literal(emitter, ty, value)
}

fn emit_less(emitter: &mut BodyEmitter<'_>, like: &TypedLiteral, r_a: u16, r_b: u16) -> u16 {
    let r_dst = emitter.alloc_reg(BOOL);
    emitter.emit(match like {
        TypedLiteral::Float(_) => Instruction::CmpLtF { r_dst, r_a, r_b },
        _ => Instruction::CmpLtI { r_dst, r_a, r_b },
    });
    r_dst
}

/// Detect if a match is a force-unwrap pattern (`expr!`):
/// exactly 2 arms: a Variable arm (success) followed by a Wildcard+Crash arm (failure).
fn is_option_force_unwrap(arms: &[TypedArm]) -> bool {
    if arms.len() != 2 {
        return false;
    }
    matches!(&arms[0].pattern, TypedPattern::Variable { .. })
        && matches!(&arms[1].pattern, TypedPattern::Wildcard { .. })
        && matches!(&arms[1].body, TypedExpr::Crash { .. })
}

fn emit_force_unwrap(
    emitter: &mut BodyEmitter<'_>,
    result_ty: Ty,
    r_scrutinee: u16,
    arms: &[TypedArm],
) -> u16 {
    // Force-unwrap (`expr!`): IS_NONE + BR_TRUE crash_label + UNWRAP + BR end + crash
    //
    // Pattern: Arm 0 = Variable (success), Arm 1 = Wildcard + Crash (failure).
    // When the option is None, we need to execute the Crash arm.
    // When the option is Some, we unwrap and bind the variable.
    let bool_ty = BOOL;
    let r_is_none = emitter.alloc_reg(bool_ty);
    emitter.emit(Instruction::IsNone {
        r_dst: r_is_none,
        r_opt: r_scrutinee,
    });

    // If NOT None (i.e., Some), skip to the crash label's complement: jump past crash.
    // Equivalently: if is_none, fall through to CRASH; if !is_none, skip to UNWRAP.
    let some_label = emitter.new_label();
    let brf_idx = emitter.instructions.len();
    emitter.emit(Instruction::BrFalse {
        r_cond: r_is_none,
        offset: 0,
    });
    emitter.add_fixup(brf_idx, some_label);

    // None branch: emit the Crash arm body
    let r_result = emitter.alloc_reg(result_ty);
    let r_crash = emit_expr(emitter, &arms[1].body);
    emitter.emit(Instruction::Mov {
        r_dst: r_result,
        r_src: r_crash,
    });

    let end_label = emitter.new_label();
    let br_idx = emitter.instructions.len();
    emitter.emit(Instruction::Br { offset: 0 });
    emitter.add_fixup(br_idx, end_label);

    // Some branch: UNWRAP and bind the variable
    emitter.mark_label_here(some_label);
    if emitter.may_change(result_ty) && is_force_unwrap(arms) {
        // Nobody can change the value inside an option, so it needs no copy here.
        emitter.emit(Instruction::Unwrap {
            r_dst: r_result,
            r_opt: r_scrutinee,
        });
        emitter.mark_label_here(end_label);
        return r_result;
    }
    let r_unwrapped = emitter.alloc_reg(result_ty);
    emitter.emit(Instruction::Unwrap {
        r_dst: r_unwrapped,
        r_opt: r_scrutinee,
    });

    // Register the binding name from the Variable pattern
    if let TypedPattern::Variable { name, .. } = &arms[0].pattern {
        emitter.locals.insert(name.clone(), r_unwrapped);
    }

    // Emit the success arm body (typically just a Var reference to the binding)
    let r_val = emit_expr(emitter, &arms[0].body);
    emitter.emit(Instruction::Mov {
        r_dst: r_result,
        r_src: r_val,
    });

    emitter.mark_label_here(end_label);
    r_result
}
