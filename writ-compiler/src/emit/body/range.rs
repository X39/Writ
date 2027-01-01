//! Loops through ranges, and the parts of arrays and strings (spec 1.6.6 to 1.6.9).

use writ_module::instruction::Instruction;

use super::BodyEmitter;
use super::expr::{emit_expr, emit_number_operator};
use super::stmt::{emit_block, emit_own};
use crate::ast::expr::BinaryOp;
use crate::check::ir::{TypedExpr, TypedStmt};
use crate::check::ty::{Ty, TyKind};

const INT: Ty = Ty(0);
const BOOL: Ty = Ty(2);

/// What `^n` counts from, as the register that holds it.
#[derive(Clone, Copy)]
pub enum Indexed {
    Array(u16),
    String(u16),
}

/// The fields of a `Range<T>` in registers.
struct Fields {
    start: u16,
    end: u16,
    start_inclusive: u16,
    end_inclusive: u16,
}

fn read_fields(emitter: &mut BodyEmitter<'_>, range: &TypedExpr, number: Ty) -> Fields {
    let r_obj = emit_expr(emitter, range);
    let TyKind::Struct(def_id) = *emitter
        .interner
        .kind(emitter.interner.resolve_infer(range.ty()))
    else {
        unreachable!("a range is a struct")
    };
    let mut read = |field, ty| {
        let field_token = emitter.builder.field_token_by_name(def_id, field);
        let field_token = field_token.expect("writ-runtime has the fields of Range");
        let r_dst = emitter.alloc_reg(ty);
        emitter.emit(Instruction::GetField {
            r_dst,
            r_obj,
            field_token,
        });
        r_dst
    };
    Fields {
        start: read("start", number),
        end: read("end", number),
        start_inclusive: read("start_inclusive", BOOL),
        end_inclusive: read("end_inclusive", BOOL),
    }
}

/// Emit `r_from + 1`.
fn next_of(emitter: &mut BodyEmitter<'_>, number: Ty, r_from: u16) -> u16 {
    let r_one = emit_one(emitter, number);
    let r_dst = emitter.alloc_reg(number);
    emit_add(emitter, number, [r_dst, r_from, r_one]);
    r_dst
}

/// Emit `register += 1`.
fn add_one(emitter: &mut BodyEmitter<'_>, number: Ty, register: u16) {
    let r_one = emit_one(emitter, number);
    emit_add(emitter, number, [register, register, r_one]);
}

fn emit_one(emitter: &mut BodyEmitter<'_>, number: Ty) -> u16 {
    let r_dst = emitter.alloc_reg(number);
    emitter.emit(match emitter.interner.kind(number) {
        TyKind::Float => Instruction::LoadFloat { r_dst, value: 1.0 },
        _ => Instruction::LoadInt { r_dst, value: 1 },
    });
    r_dst
}

fn emit_add(emitter: &mut BodyEmitter<'_>, number: Ty, [r_dst, r_a, r_b]: [u16; 3]) {
    emitter.emit(match emitter.interner.kind(number) {
        TyKind::Float => Instruction::AddF { r_dst, r_a, r_b },
        _ => Instruction::AddI { r_dst, r_a, r_b },
    });
}

/// `if r_cond == when { register += 1 }`
fn add_one_if(emitter: &mut BodyEmitter<'_>, number: Ty, r_cond: u16, when: bool, register: u16) {
    let behind = emitter.new_label();
    emitter.branch(r_cond, !when, behind);
    add_one(emitter, number, register);
    emitter.mark_label_here(behind);
}

/// Emit an index of `indexed`. In it, `^n` counts from the end of that.
pub(super) fn emit_index(
    emitter: &mut BodyEmitter<'_>,
    indexed: Indexed,
    index: &TypedExpr,
) -> u16 {
    let outer = emitter.indexed.replace(indexed);
    let r_index = emit_expr(emitter, index);
    emitter.indexed = outer;
    r_index
}

/// Emit `^n` as the length minus n.
pub(super) fn emit_from_end(emitter: &mut BodyEmitter<'_>, count: &TypedExpr) -> u16 {
    let indexed = emitter.indexed.expect("^ is checked to be in []");
    let r_b = emit_expr(emitter, count);
    let r_a = emitter.alloc_reg(INT);
    emitter.emit(match indexed {
        Indexed::Array(r_arr) => Instruction::ArrayLen { r_dst: r_a, r_arr },
        Indexed::String(r_str) => Instruction::StrLen { r_dst: r_a, r_str },
    });
    let r_dst = emitter.alloc_reg(INT);
    emitter.emit(Instruction::SubI { r_dst, r_a, r_b });
    r_dst
}

/// Emit `array[index]`, which is an element or, for a range, a part.
pub(super) fn emit_array_index(
    emitter: &mut BodyEmitter<'_>,
    ty: Ty,
    array: &TypedExpr,
    index: &TypedExpr,
) -> u16 {
    let r_arr = emit_expr(emitter, array);
    let index_ty = emitter.interner.resolve_infer(index.ty());
    if !matches!(index, TypedExpr::Range { .. })
        && !matches!(emitter.interner.kind(index_ty), TyKind::Struct(_))
    {
        let r_idx = emit_index(emitter, Indexed::Array(r_arr), index);
        let r_dst = emitter.alloc_reg(ty);
        emitter.emit(Instruction::ArrayLoad {
            r_dst,
            r_arr,
            r_idx,
        });
        return r_dst;
    }
    let (r_start, r_end) = if let TypedExpr::Range {
        start: Some(start),
        end: Some(end),
        inclusive,
        ..
    } = index
    {
        let r_start = emit_index(emitter, Indexed::Array(r_arr), start);
        let mut r_end = emit_index(emitter, Indexed::Array(r_arr), end);
        if *inclusive {
            r_end = next_of(emitter, INT, r_end);
        }
        (r_start, r_end)
    } else {
        let range = read_fields(emitter, index, INT);
        add_one_if(emitter, INT, range.start_inclusive, false, range.start);
        add_one_if(emitter, INT, range.end_inclusive, true, range.end);
        (range.start, range.end)
    };
    let r_dst = emitter.alloc_reg(ty);
    emitter.emit(Instruction::ArraySlice {
        r_dst,
        r_arr,
        r_start,
        r_end,
    });
    r_dst
}

/// Emit `for binding in range { body }`. `number` is the type of the binding.
///
/// ```text
/// r_iter = start
/// loop_start:
///   if the end is behind r_iter: go to loop_end
///   body
/// loop_next:
///   r_iter = r_iter + 1
///   go to loop_start
/// loop_end:
/// ```
pub(super) fn emit_for_range(
    emitter: &mut BodyEmitter<'_>,
    binding: &str,
    number: Ty,
    range: &TypedExpr,
    body: &[TypedStmt],
) {
    let number = emitter.interner.resolve_infer(number);
    let is_float = *emitter.interner.kind(number) == TyKind::Float;
    let loop_start = emitter.new_label();
    let loop_next = emitter.new_label();
    let loop_end = emitter.new_label();
    let loop_body = emitter.new_label();

    let r_iter;
    if let TypedExpr::Range {
        start: Some(start),
        end: Some(end),
        inclusive,
        ..
    } = range
    {
        r_iter = emit_own(emitter, start, true);
        let mut r_end = emit_own(emitter, end, false);
        // Whole numbers up to the end are those before the next one.
        if *inclusive && !is_float {
            r_end = next_of(emitter, INT, r_end);
        }
        emitter.push_loop(loop_end, loop_next);
        emitter.mark_label_here(loop_start);
        let operator = match *inclusive && is_float {
            true => BinaryOp::LtEq,
            false => BinaryOp::Lt,
        };
        let r_cond = emit_number_operator(emitter, &operator, r_iter, r_end, number);
        emitter.branch(r_cond, false, loop_end);
    } else {
        let range = read_fields(emitter, range, number);
        r_iter = range.start;
        add_one_if(emitter, number, range.start_inclusive, false, r_iter);
        emitter.push_loop(loop_end, loop_next);
        emitter.mark_label_here(loop_start);
        let r_less = emit_number_operator(emitter, &BinaryOp::Lt, r_iter, range.end, number);
        emitter.branch(r_less, true, loop_body);
        emitter.branch(range.end_inclusive, false, loop_end);
        let r_same = emit_number_operator(emitter, &BinaryOp::Eq, r_iter, range.end, number);
        emitter.branch(r_same, false, loop_end);
    }
    emitter.mark_label_here(loop_body);

    // The number changes only between two rounds, not for the names of the body.
    emitter.changing.remove(&r_iter);
    let names = emitter.locals.clone();
    emitter.locals.insert(binding.to_string(), r_iter);
    emit_block(emitter, body);
    emitter.locals = names;

    // `continue` goes on here, with the next number.
    emitter.mark_label_here(loop_next);
    add_one(emitter, number, r_iter);
    let back = emitter.instructions.len();
    emitter.emit(Instruction::Br { offset: 0 });
    emitter.add_fixup(back, loop_start);

    emitter.mark_label_here(loop_end);
    emitter.pop_loop();
}
