//! The `==` of two values of the same type, and the operator that the compiler writes
//! for structs and enums.

use writ_module::instruction::Instruction;

use crate::check::ir::Equality;
use crate::check::ty::{Ty, TyKind};
use crate::resolve::def_map::DefId;

use super::super::BodyEmitter;
use super::super::call::pack_args_consecutive;

const INT: Ty = Ty(0);
const BOOL: Ty = Ty(2);

/// Emit `a == b` for two values of one type.
pub(super) fn emit_equal(emitter: &mut BodyEmitter<'_>, r_a: u16, r_b: u16, ty: Ty) -> u16 {
    let ty = emitter.interner.resolve_infer(ty);
    let r_dst = emitter.alloc_reg(BOOL);
    let instruction = match emitter.interner.kind(ty) {
        TyKind::Int => Instruction::CmpEqI { r_dst, r_a, r_b },
        TyKind::Float => Instruction::CmpEqF { r_dst, r_a, r_b },
        TyKind::Bool => Instruction::CmpEqB { r_dst, r_a, r_b },
        TyKind::String => Instruction::CmpEqS { r_dst, r_a, r_b },
        TyKind::Void
        | TyKind::Array(_)
        | TyKind::Func { .. }
        | TyKind::TaskHandle(_)
        | TyKind::ReflectionType(_) => Instruction::CmpEqR { r_dst, r_a, r_b },
        TyKind::Struct(def_id)
        | TyKind::Class(def_id)
        | TyKind::Entity(def_id)
        | TyKind::Enum(def_id)
            if emitter.builder.equality.get(def_id) == Some(&Equality::Reference) =>
        {
            Instruction::CmpEqR { r_dst, r_a, r_b }
        }
        // The value itself knows its operator.
        _ => {
            let r_base = pack_args_consecutive(emitter, &[r_a, r_b]);
            Instruction::CallVirt {
                r_dst,
                r_obj: r_base,
                contract_idx: emitter.builder.type_ref_token_by_name("Eq"),
                slot: 0,
                r_base,
                argc: 2,
            }
        }
    };
    emitter.emit(instruction);
    r_dst
}

/// Return `false` if the register holds that.
fn return_if_false(emitter: &mut BodyEmitter<'_>, r_cond: u16) {
    let go_on = emitter.new_label();
    let branch = emitter.instructions.len();
    emitter.emit(Instruction::BrTrue { r_cond, offset: 0 });
    emitter.add_fixup(branch, go_on);
    emitter.emit(Instruction::Ret { r_src: r_cond });
    emitter.mark_label_here(go_on);
}

/// Return whether the values inside of r0 and r1 are equal. `read` makes the instruction
/// that takes one of them out of a register.
fn return_all_equal(
    emitter: &mut BodyEmitter<'_>,
    types: &[Ty],
    read: impl Fn(usize, u16, u16) -> Instruction,
) {
    let mut before = None;
    for (at, ty) in types.iter().enumerate() {
        if let Some(r_same) = before {
            return_if_false(emitter, r_same);
        }
        let [r_a, r_b] = [0, 1].map(|r_from| {
            let r_dst = emitter.alloc_reg(*ty);
            emitter.emit(read(at, r_dst, r_from));
            r_dst
        });
        before = Some(emit_equal(emitter, r_a, r_b, *ty));
    }
    let r_src = before.unwrap_or_else(|| {
        let r_dst = emitter.alloc_reg(BOOL);
        emitter.emit(Instruction::LoadTrue { r_dst });
        r_dst
    });
    emitter.emit(Instruction::Ret { r_src });
}

/// Emit the body of the `==` that a struct or enum gets if it declares none. The two
/// values are in r0 and r1.
pub(crate) fn emit_written_equality(
    emitter: &mut BodyEmitter<'_>,
    def_id: DefId,
    ty: Ty,
    variants: &[Vec<Ty>],
) {
    let (r_a, r_b) = (emitter.alloc_reg(ty), emitter.alloc_reg(ty));
    if matches!(emitter.interner.kind(ty), TyKind::Struct(_)) {
        let fields = emitter
            .struct_field_types
            .get(&def_id)
            .into_iter()
            .flatten();
        let (tokens, types): (Vec<_>, Vec<_>) = fields
            .map(|(name, ty)| {
                let token = emitter.builder.field_token_by_name(def_id, name);
                let token =
                    token.unwrap_or_else(|| panic!("the field `{name}` has no metadata operand"));
                (token, *ty)
            })
            .unzip();
        return return_all_equal(emitter, &types, |at, r_dst, r_obj| Instruction::GetField {
            r_dst,
            r_obj,
            field_token: tokens[at],
        });
    }

    let [r_tag, r_other] = [r_a, r_b].map(|r_enum| {
        let r_dst = emitter.alloc_reg(INT);
        emitter.emit(Instruction::GetTag { r_dst, r_enum });
        r_dst
    });
    let r_same = emitter.alloc_reg(BOOL);
    emitter.emit(Instruction::CmpEqI {
        r_dst: r_same,
        r_a: r_tag,
        r_b: r_other,
    });
    if variants.iter().any(|types| !types.is_empty()) {
        return_if_false(emitter, r_same);
    }
    let variants = variants.iter().enumerate();
    for (tag, types) in variants.filter(|(_, types)| !types.is_empty()) {
        let next = emitter.new_label();
        let (r_wanted, r_is) = (emitter.alloc_reg(INT), emitter.alloc_reg(BOOL));
        emitter.emit(Instruction::LoadInt {
            r_dst: r_wanted,
            value: tag as i64,
        });
        emitter.emit(Instruction::CmpEqI {
            r_dst: r_is,
            r_a: r_tag,
            r_b: r_wanted,
        });
        let branch = emitter.instructions.len();
        emitter.emit(Instruction::BrFalse {
            r_cond: r_is,
            offset: 0,
        });
        emitter.add_fixup(branch, next);
        return_all_equal(emitter, types, |at, r_dst, r_enum| {
            Instruction::ExtractField {
                r_dst,
                r_enum,
                field_idx: at as u16,
            }
        });
        emitter.mark_label_here(next);
    }
    // The same variant, and one without values.
    emitter.emit(Instruction::Ret { r_src: r_same });
}
