//! Binary operation emission for IL method bodies.

use writ_module::instruction::Instruction;

use crate::ast::expr::BinaryOp;
use crate::check::ty::{Ty, TyKind};

use super::super::BodyEmitter;
use super::super::call::pack_args_consecutive;
use super::eq::emit_equal;

/// Whether the operands of a comparison are floats. The result of a comparison is
/// always a bool, so only the operands tell which instruction to use.
fn compares_floats(emitter: &BodyEmitter<'_>, operand_ty: Ty) -> bool {
    let operand_ty = emitter.interner.resolve_infer(operand_ty);
    matches!(emitter.interner.kind(operand_ty), TyKind::Float)
}

/// Emit `a < b`.
fn emit_less(emitter: &mut BodyEmitter<'_>, r_a: u16, r_b: u16, operand_ty: Ty) -> u16 {
    let r_dst = emitter.alloc_reg(Ty(2));
    if compares_floats(emitter, operand_ty) {
        emitter.emit(Instruction::CmpLtF { r_dst, r_a, r_b });
    } else {
        emitter.emit(Instruction::CmpLtI { r_dst, r_a, r_b });
    }
    r_dst
}

/// Emit `a <= b`.
fn emit_less_or_equal(emitter: &mut BodyEmitter<'_>, r_a: u16, r_b: u16, operand_ty: Ty) -> u16 {
    if !compares_floats(emitter, operand_ty) {
        // a <= b  ≡  !(b < a)
        let r_src = emit_less(emitter, r_b, r_a, operand_ty);
        let r_dst = emitter.alloc_reg(Ty(2));
        emitter.emit(Instruction::Not { r_dst, r_src });
        return r_dst;
    }
    // Every comparison with NaN is false, so !(b < a) would be wrong for floats:
    // a <= b is a < b, or else a == b.
    let r_dst = emit_less(emitter, r_a, r_b, operand_ty);
    let done = emitter.new_label();
    let branch = emitter.instructions.len();
    emitter.emit(Instruction::BrTrue {
        r_cond: r_dst,
        offset: 0,
    });
    emitter.add_fixup(branch, done);
    emitter.emit(Instruction::CmpEqF { r_dst, r_a, r_b });
    emitter.mark_label_here(done);
    r_dst
}

/// Emit a comparison of two numbers of the same type.
pub(in crate::emit::body) fn emit_number_operator(
    emitter: &mut BodyEmitter<'_>,
    op: &BinaryOp,
    r_a: u16,
    r_b: u16,
    number: Ty,
) -> u16 {
    emit_binary(emitter, Ty(2), op, r_a, r_b, number)
}

/// Emit an operator that is a method of a contract. The type of the operands is only
/// needed for `<=` and `>=`, which also ask whether the two are equal.
pub(super) fn emit_own_operator(
    emitter: &mut BodyEmitter<'_>,
    ty: Ty,
    op: &BinaryOp,
    r_a: u16,
    r_b: u16,
    contract: Ty,
    operand_ty: Ty,
) -> u16 {
    let def_id = match emitter.interner.kind(contract) {
        TyKind::Contract(def_id) => Some(*def_id),
        _ => None,
    };
    let contract_idx = emitter
        .builder
        .type_spec_token_for_encoded_ty(contract, emitter.interner)
        .or_else(|| emitter.builder.token_for_def(def_id?))
        .expect("the contract of a checked operator must have a token")
        .0;
    // a > b is b < a.
    let args = match op {
        BinaryOp::Gt | BinaryOp::GtEq => [r_b, r_a],
        _ => [r_a, r_b],
    };
    let r_dst = emitter.alloc_reg(ty);
    let r_base = pack_args_consecutive(emitter, &args);
    emitter.emit(Instruction::CallVirt {
        r_dst,
        r_obj: r_base,
        contract_idx,
        slot: 0,
        r_base,
        argc: 2,
    });
    if *op == BinaryOp::NotEq {
        emitter.emit(Instruction::Not {
            r_dst,
            r_src: r_dst,
        });
    }
    if matches!(op, BinaryOp::LtEq | BinaryOp::GtEq) {
        let done = emitter.new_label();
        let branch = emitter.instructions.len();
        emitter.emit(Instruction::BrTrue {
            r_cond: r_dst,
            offset: 0,
        });
        emitter.add_fixup(branch, done);
        let r_src = emit_binary(emitter, ty, &BinaryOp::Eq, r_a, r_b, operand_ty);
        emitter.emit(Instruction::Mov { r_dst, r_src });
        emitter.mark_label_here(done);
    }
    r_dst
}

/// Emit code for a binary operation. Returns the destination register.
///
/// `ty` is the result type; `operand_ty` is the type of the left/right operands
/// (used by the comparisons, where ty is always Bool).
pub(super) fn emit_binary(
    emitter: &mut BodyEmitter<'_>,
    ty: Ty,
    op: &BinaryOp,
    r_a: u16,
    r_b: u16,
    operand_ty: Ty,
) -> u16 {
    let ty_kind = emitter.interner.kind(ty).clone();

    match op {
        // ── Arithmetic ───────────────────────────────────────────────────────
        BinaryOp::Add => match ty_kind {
            TyKind::Int => {
                let r_dst = emitter.alloc_reg(ty);
                emitter.emit(Instruction::AddI { r_dst, r_a, r_b });
                r_dst
            }
            TyKind::Float => {
                let r_dst = emitter.alloc_reg(ty);
                emitter.emit(Instruction::AddF { r_dst, r_a, r_b });
                r_dst
            }
            TyKind::String => {
                // EMIT-20: string + string -> STR_CONCAT
                let r_dst = emitter.alloc_reg(ty);
                emitter.emit(Instruction::StrConcat { r_dst, r_a, r_b });
                r_dst
            }
            _ => {
                let r_dst = emitter.alloc_reg(ty);
                emitter.emit(Instruction::AddI { r_dst, r_a, r_b });
                r_dst
            }
        },
        BinaryOp::Sub => match ty_kind {
            TyKind::Int => {
                let r_dst = emitter.alloc_reg(ty);
                emitter.emit(Instruction::SubI { r_dst, r_a, r_b });
                r_dst
            }
            TyKind::Float => {
                let r_dst = emitter.alloc_reg(ty);
                emitter.emit(Instruction::SubF { r_dst, r_a, r_b });
                r_dst
            }
            _ => {
                let r_dst = emitter.alloc_reg(ty);
                emitter.emit(Instruction::SubI { r_dst, r_a, r_b });
                r_dst
            }
        },
        BinaryOp::Mul => match ty_kind {
            TyKind::Int => {
                let r_dst = emitter.alloc_reg(ty);
                emitter.emit(Instruction::MulI { r_dst, r_a, r_b });
                r_dst
            }
            TyKind::Float => {
                let r_dst = emitter.alloc_reg(ty);
                emitter.emit(Instruction::MulF { r_dst, r_a, r_b });
                r_dst
            }
            _ => {
                let r_dst = emitter.alloc_reg(ty);
                emitter.emit(Instruction::MulI { r_dst, r_a, r_b });
                r_dst
            }
        },
        BinaryOp::Div => match ty_kind {
            TyKind::Int => {
                let r_dst = emitter.alloc_reg(ty);
                emitter.emit(Instruction::DivI { r_dst, r_a, r_b });
                r_dst
            }
            TyKind::Float => {
                let r_dst = emitter.alloc_reg(ty);
                emitter.emit(Instruction::DivF { r_dst, r_a, r_b });
                r_dst
            }
            _ => {
                let r_dst = emitter.alloc_reg(ty);
                emitter.emit(Instruction::DivI { r_dst, r_a, r_b });
                r_dst
            }
        },
        BinaryOp::Mod => match ty_kind {
            TyKind::Int => {
                let r_dst = emitter.alloc_reg(ty);
                emitter.emit(Instruction::ModI { r_dst, r_a, r_b });
                r_dst
            }
            TyKind::Float => {
                let r_dst = emitter.alloc_reg(ty);
                emitter.emit(Instruction::ModF { r_dst, r_a, r_b });
                r_dst
            }
            _ => {
                let r_dst = emitter.alloc_reg(ty);
                emitter.emit(Instruction::ModI { r_dst, r_a, r_b });
                r_dst
            }
        },

        // ── Comparison — Equality ─────────────────────────────────────────────
        BinaryOp::Eq => emit_equal(emitter, r_a, r_b, operand_ty),
        BinaryOp::NotEq => {
            let r_src = emit_equal(emitter, r_a, r_b, operand_ty);
            let r_dst = emitter.alloc_reg(ty);
            emitter.emit(Instruction::Not { r_dst, r_src });
            r_dst
        }
        BinaryOp::Lt => emit_less(emitter, r_a, r_b, operand_ty),
        // a > b  ≡  b < a
        BinaryOp::Gt => emit_less(emitter, r_b, r_a, operand_ty),
        BinaryOp::LtEq => emit_less_or_equal(emitter, r_a, r_b, operand_ty),
        // a >= b  ≡  b <= a
        BinaryOp::GtEq => emit_less_or_equal(emitter, r_b, r_a, operand_ty),

        // ── Logical ───────────────────────────────────────────────────────────
        BinaryOp::And | BinaryOp::Or => {
            unreachable!("logical operators require short-circuit emission")
        }

        // ── Bitwise ───────────────────────────────────────────────────────────
        BinaryOp::BitAnd => {
            let r_dst = emitter.alloc_reg(ty);
            emitter.emit(Instruction::BitAnd { r_dst, r_a, r_b });
            r_dst
        }
        BinaryOp::BitOr => {
            let r_dst = emitter.alloc_reg(ty);
            emitter.emit(Instruction::BitOr { r_dst, r_a, r_b });
            r_dst
        }
        BinaryOp::Shl => {
            let r_dst = emitter.alloc_reg(ty);
            emitter.emit(Instruction::Shl { r_dst, r_a, r_b });
            r_dst
        }
        BinaryOp::Shr => {
            let r_dst = emitter.alloc_reg(ty);
            emitter.emit(Instruction::Shr { r_dst, r_a, r_b });
            r_dst
        }
    }
}
