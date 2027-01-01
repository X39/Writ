use crate::value::Value;
use writ_module::heap::read_blob;
use writ_module::instruction::ArrayDefaultKind;

use super::{ExecContext, ExecutionResult, helpers};

// ── Meta / Crash ───────────────────────────────────────────────

#[inline]
pub(super) fn exec_crash(ctx: &mut ExecContext<'_>, r_msg: u16) -> ExecutionResult {
    let frame = ctx.task.call_stack.last().unwrap();
    let msg = match frame.registers[r_msg as usize] {
        Value::Ref(href) => match ctx.heap.read_string(href) {
            Ok(s) => s.to_string(),
            Err(_) => format!("crash with non-string value in r{}", r_msg),
        },
        _ => format!("crash with non-string value in r{}", r_msg),
    };
    ExecutionResult::Crash(msg)
}

// ── Data Movement ──────────────────────────────────────────────

#[inline]
pub(super) fn exec_mov(ctx: &mut ExecContext<'_>, r_dst: u16, r_src: u16) -> ExecutionResult {
    let frame = ctx.task.call_stack.last_mut().unwrap();
    let mut value = frame.registers[r_src as usize];
    if matches!(value, Value::Struct { .. }) {
        let module = &ctx.modules[ctx.current_module_idx].module;
        let types = &module.method_bodies[frame.method_idx].register_types;
        let ty = types.get(r_dst as usize);
        let ty = ty.and_then(|ty| read_blob(&module.blob_heap, *ty).ok());
        // A `void` register only lends the struct on, for the arguments of a call.
        if ty.is_some_and(|ty| ty.first().is_some_and(|tag| *tag != 0)) {
            value = helpers::copy_value(value, ctx.heap, ctx.modules);
        }
    }
    frame.registers[r_dst as usize] = value;
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_load_int(ctx: &mut ExecContext<'_>, r_dst: u16, value: i64) -> ExecutionResult {
    let frame = ctx.task.call_stack.last_mut().unwrap();
    frame.registers[r_dst as usize] = Value::Int(value);
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_load_float(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    value: f64,
) -> ExecutionResult {
    let frame = ctx.task.call_stack.last_mut().unwrap();
    frame.registers[r_dst as usize] = Value::Float(value);
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_load_true(ctx: &mut ExecContext<'_>, r_dst: u16) -> ExecutionResult {
    let frame = ctx.task.call_stack.last_mut().unwrap();
    frame.registers[r_dst as usize] = Value::Bool(true);
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_load_false(ctx: &mut ExecContext<'_>, r_dst: u16) -> ExecutionResult {
    let frame = ctx.task.call_stack.last_mut().unwrap();
    frame.registers[r_dst as usize] = Value::Bool(false);
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_load_string(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    string_idx: u32,
) -> ExecutionResult {
    let module = &ctx.modules[ctx.current_module_idx];
    let s = match writ_module::heap::read_string(&module.module.string_heap, string_idx) {
        Ok(s) => s.to_string(),
        Err(_) => return ExecutionResult::Crash(format!("invalid string index {}", string_idx)),
    };
    let href = ctx.heap.alloc_string(&s);
    let frame = ctx.task.call_stack.last_mut().unwrap();
    frame.registers[r_dst as usize] = Value::Ref(href);
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_load_null(ctx: &mut ExecContext<'_>, r_dst: u16) -> ExecutionResult {
    let frame = ctx.task.call_stack.last_mut().unwrap();
    frame.registers[r_dst as usize] = Value::Void;
    ExecutionResult::Continue
}

// ── Control Flow ───────────────────────────────────────────────

#[inline]
pub(super) fn exec_br(ctx: &mut ExecContext<'_>, offset: i32) -> ExecutionResult {
    let frame = ctx.task.call_stack.last_mut().unwrap();
    frame.pc = offset as usize;
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_br_true(ctx: &mut ExecContext<'_>, r_cond: u16, offset: i32) -> ExecutionResult {
    let frame = ctx.task.call_stack.last_mut().unwrap();
    if helpers::extract_bool(&frame.registers[r_cond as usize]) {
        frame.pc = offset as usize;
    }
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_br_false(
    ctx: &mut ExecContext<'_>,
    r_cond: u16,
    offset: i32,
) -> ExecutionResult {
    let frame = ctx.task.call_stack.last_mut().unwrap();
    if !helpers::extract_bool(&frame.registers[r_cond as usize]) {
        frame.pc = offset as usize;
    }
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_switch(
    ctx: &mut ExecContext<'_>,
    r_tag: u16,
    offsets: &[i32],
) -> ExecutionResult {
    let frame = ctx.task.call_stack.last_mut().unwrap();
    let tag = usize::try_from(helpers::extract_int(&frame.registers[r_tag as usize]));
    // Any other tag goes on with the next instruction.
    if let Some(offset) = tag.ok().and_then(|tag| offsets.get(tag)) {
        frame.pc = *offset as usize;
    }
    ExecutionResult::Continue
}

// ── Integer Arithmetic ─────────────────────────────────────────

#[inline]
pub(super) fn exec_add_i(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    r_a: u16,
    r_b: u16,
) -> ExecutionResult {
    let frame = ctx.task.call_stack.last_mut().unwrap();
    let a = helpers::extract_int(&frame.registers[r_a as usize]);
    let b = helpers::extract_int(&frame.registers[r_b as usize]);
    frame.registers[r_dst as usize] = Value::Int(a.wrapping_add(b));
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_sub_i(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    r_a: u16,
    r_b: u16,
) -> ExecutionResult {
    let frame = ctx.task.call_stack.last_mut().unwrap();
    let a = helpers::extract_int(&frame.registers[r_a as usize]);
    let b = helpers::extract_int(&frame.registers[r_b as usize]);
    frame.registers[r_dst as usize] = Value::Int(a.wrapping_sub(b));
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_mul_i(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    r_a: u16,
    r_b: u16,
) -> ExecutionResult {
    let frame = ctx.task.call_stack.last_mut().unwrap();
    let a = helpers::extract_int(&frame.registers[r_a as usize]);
    let b = helpers::extract_int(&frame.registers[r_b as usize]);
    frame.registers[r_dst as usize] = Value::Int(a.wrapping_mul(b));
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_div_i(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    r_a: u16,
    r_b: u16,
) -> ExecutionResult {
    let frame = ctx.task.call_stack.last_mut().unwrap();
    let a = helpers::extract_int(&frame.registers[r_a as usize]);
    let b = helpers::extract_int(&frame.registers[r_b as usize]);
    if b == 0 {
        return ExecutionResult::Crash("division by zero".into());
    }
    frame.registers[r_dst as usize] = Value::Int(a / b);
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_mod_i(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    r_a: u16,
    r_b: u16,
) -> ExecutionResult {
    let frame = ctx.task.call_stack.last_mut().unwrap();
    let a = helpers::extract_int(&frame.registers[r_a as usize]);
    let b = helpers::extract_int(&frame.registers[r_b as usize]);
    if b == 0 {
        return ExecutionResult::Crash("division by zero".into());
    }
    frame.registers[r_dst as usize] = Value::Int(a % b);
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_neg_i(ctx: &mut ExecContext<'_>, r_dst: u16, r_src: u16) -> ExecutionResult {
    let frame = ctx.task.call_stack.last_mut().unwrap();
    let v = helpers::extract_int(&frame.registers[r_src as usize]);
    frame.registers[r_dst as usize] = Value::Int(-v);
    ExecutionResult::Continue
}

// ── Float Arithmetic ───────────────────────────────────────────

#[inline]
pub(super) fn exec_add_f(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    r_a: u16,
    r_b: u16,
) -> ExecutionResult {
    let frame = ctx.task.call_stack.last_mut().unwrap();
    let a = helpers::extract_float(&frame.registers[r_a as usize]);
    let b = helpers::extract_float(&frame.registers[r_b as usize]);
    frame.registers[r_dst as usize] = Value::Float(a + b);
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_sub_f(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    r_a: u16,
    r_b: u16,
) -> ExecutionResult {
    let frame = ctx.task.call_stack.last_mut().unwrap();
    let a = helpers::extract_float(&frame.registers[r_a as usize]);
    let b = helpers::extract_float(&frame.registers[r_b as usize]);
    frame.registers[r_dst as usize] = Value::Float(a - b);
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_mul_f(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    r_a: u16,
    r_b: u16,
) -> ExecutionResult {
    let frame = ctx.task.call_stack.last_mut().unwrap();
    let a = helpers::extract_float(&frame.registers[r_a as usize]);
    let b = helpers::extract_float(&frame.registers[r_b as usize]);
    frame.registers[r_dst as usize] = Value::Float(a * b);
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_div_f(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    r_a: u16,
    r_b: u16,
) -> ExecutionResult {
    let frame = ctx.task.call_stack.last_mut().unwrap();
    let a = helpers::extract_float(&frame.registers[r_a as usize]);
    let b = helpers::extract_float(&frame.registers[r_b as usize]);
    frame.registers[r_dst as usize] = Value::Float(a / b);
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_mod_f(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    r_a: u16,
    r_b: u16,
) -> ExecutionResult {
    let frame = ctx.task.call_stack.last_mut().unwrap();
    let a = helpers::extract_float(&frame.registers[r_a as usize]);
    let b = helpers::extract_float(&frame.registers[r_b as usize]);
    frame.registers[r_dst as usize] = Value::Float(a % b);
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_neg_f(ctx: &mut ExecContext<'_>, r_dst: u16, r_src: u16) -> ExecutionResult {
    let frame = ctx.task.call_stack.last_mut().unwrap();
    let v = helpers::extract_float(&frame.registers[r_src as usize]);
    frame.registers[r_dst as usize] = Value::Float(-v);
    ExecutionResult::Continue
}

// ── Bitwise & Logical ──────────────────────────────────────────

#[inline]
pub(super) fn exec_bit_and(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    r_a: u16,
    r_b: u16,
) -> ExecutionResult {
    let frame = ctx.task.call_stack.last_mut().unwrap();
    let a = helpers::extract_int(&frame.registers[r_a as usize]);
    let b = helpers::extract_int(&frame.registers[r_b as usize]);
    frame.registers[r_dst as usize] = Value::Int(a & b);
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_bit_or(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    r_a: u16,
    r_b: u16,
) -> ExecutionResult {
    let frame = ctx.task.call_stack.last_mut().unwrap();
    let a = helpers::extract_int(&frame.registers[r_a as usize]);
    let b = helpers::extract_int(&frame.registers[r_b as usize]);
    frame.registers[r_dst as usize] = Value::Int(a | b);
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_shl(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    r_a: u16,
    r_b: u16,
) -> ExecutionResult {
    let frame = ctx.task.call_stack.last_mut().unwrap();
    let a = helpers::extract_int(&frame.registers[r_a as usize]);
    let b = helpers::extract_int(&frame.registers[r_b as usize]);
    frame.registers[r_dst as usize] = Value::Int(a << (b & 63));
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_shr(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    r_a: u16,
    r_b: u16,
) -> ExecutionResult {
    let frame = ctx.task.call_stack.last_mut().unwrap();
    let a = helpers::extract_int(&frame.registers[r_a as usize]);
    let b = helpers::extract_int(&frame.registers[r_b as usize]);
    frame.registers[r_dst as usize] = Value::Int(a >> (b & 63));
    ExecutionResult::Continue
}

/// Logical NOT. Operand must be bool (spec §52_3_4_bitwise_logical.md).
#[inline]
pub(super) fn exec_not(ctx: &mut ExecContext<'_>, r_dst: u16, r_src: u16) -> ExecutionResult {
    let frame = ctx.task.call_stack.last_mut().unwrap();
    let v = helpers::extract_bool(&frame.registers[r_src as usize]);
    frame.registers[r_dst as usize] = Value::Bool(!v);
    ExecutionResult::Continue
}

// ── Comparison ─────────────────────────────────────────────────

#[inline]
pub(super) fn exec_cmp_eq_i(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    r_a: u16,
    r_b: u16,
) -> ExecutionResult {
    let frame = ctx.task.call_stack.last_mut().unwrap();
    let a = helpers::extract_int(&frame.registers[r_a as usize]);
    let b = helpers::extract_int(&frame.registers[r_b as usize]);
    frame.registers[r_dst as usize] = Value::Bool(a == b);
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_cmp_eq_f(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    r_a: u16,
    r_b: u16,
) -> ExecutionResult {
    let frame = ctx.task.call_stack.last_mut().unwrap();
    let a = helpers::extract_float(&frame.registers[r_a as usize]);
    let b = helpers::extract_float(&frame.registers[r_b as usize]);
    frame.registers[r_dst as usize] = Value::Bool(a == b);
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_cmp_eq_b(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    r_a: u16,
    r_b: u16,
) -> ExecutionResult {
    let frame = ctx.task.call_stack.last_mut().unwrap();
    let a = helpers::extract_bool(&frame.registers[r_a as usize]);
    let b = helpers::extract_bool(&frame.registers[r_b as usize]);
    frame.registers[r_dst as usize] = Value::Bool(a == b);
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_cmp_eq_s(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    r_a: u16,
    r_b: u16,
) -> ExecutionResult {
    // CRITICAL: Compare string CONTENT, not HeapRef indices
    let frame = ctx.task.call_stack.last().unwrap();
    let href_a = helpers::extract_ref(&frame.registers[r_a as usize]);
    let href_b = helpers::extract_ref(&frame.registers[r_b as usize]);
    let sa = match ctx.heap.read_string(href_a) {
        Ok(s) => s.to_string(),
        Err(_) => return ExecutionResult::Crash("CmpEqS: left operand is not a string".into()),
    };
    let sb = match ctx.heap.read_string(href_b) {
        Ok(s) => s.to_string(),
        Err(_) => return ExecutionResult::Crash("CmpEqS: right operand is not a string".into()),
    };
    let eq = sa == sb;
    let frame = ctx.task.call_stack.last_mut().unwrap();
    frame.registers[r_dst as usize] = Value::Bool(eq);
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_cmp_eq_r(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    r_a: u16,
    r_b: u16,
) -> ExecutionResult {
    let registers = &mut ctx.task.call_stack.last_mut().unwrap().registers;
    let same = registers[r_a as usize] == registers[r_b as usize];
    registers[r_dst as usize] = Value::Bool(same);
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_cmp_lt_i(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    r_a: u16,
    r_b: u16,
) -> ExecutionResult {
    let frame = ctx.task.call_stack.last_mut().unwrap();
    let a = helpers::extract_int(&frame.registers[r_a as usize]);
    let b = helpers::extract_int(&frame.registers[r_b as usize]);
    frame.registers[r_dst as usize] = Value::Bool(a < b);
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_cmp_lt_f(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    r_a: u16,
    r_b: u16,
) -> ExecutionResult {
    let frame = ctx.task.call_stack.last_mut().unwrap();
    let a = helpers::extract_float(&frame.registers[r_a as usize]);
    let b = helpers::extract_float(&frame.registers[r_b as usize]);
    frame.registers[r_dst as usize] = Value::Bool(a < b);
    ExecutionResult::Continue
}

// ── Conversion ─────────────────────────────────────────────────

#[inline]
pub(super) fn exec_i2f(ctx: &mut ExecContext<'_>, r_dst: u16, r_src: u16) -> ExecutionResult {
    let frame = ctx.task.call_stack.last_mut().unwrap();
    let v = helpers::extract_int(&frame.registers[r_src as usize]);
    frame.registers[r_dst as usize] = Value::Float(v as f64);
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_f2i(ctx: &mut ExecContext<'_>, r_dst: u16, r_src: u16) -> ExecutionResult {
    let frame = ctx.task.call_stack.last_mut().unwrap();
    let v = helpers::extract_float(&frame.registers[r_src as usize]);
    frame.registers[r_dst as usize] = Value::Int(v as i64);
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_i2s(ctx: &mut ExecContext<'_>, r_dst: u16, r_src: u16) -> ExecutionResult {
    let frame = ctx.task.call_stack.last().unwrap();
    let v = helpers::extract_int(&frame.registers[r_src as usize]);
    let s = v.to_string();
    let href = ctx.heap.alloc_string(&s);
    let frame = ctx.task.call_stack.last_mut().unwrap();
    frame.registers[r_dst as usize] = Value::Ref(href);
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_f2s(ctx: &mut ExecContext<'_>, r_dst: u16, r_src: u16) -> ExecutionResult {
    let frame = ctx.task.call_stack.last().unwrap();
    let v = helpers::extract_float(&frame.registers[r_src as usize]);
    let s = v.to_string();
    let href = ctx.heap.alloc_string(&s);
    let frame = ctx.task.call_stack.last_mut().unwrap();
    frame.registers[r_dst as usize] = Value::Ref(href);
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_b2s(ctx: &mut ExecContext<'_>, r_dst: u16, r_src: u16) -> ExecutionResult {
    let frame = ctx.task.call_stack.last().unwrap();
    let v = helpers::extract_bool(&frame.registers[r_src as usize]);
    let s = v.to_string();
    let href = ctx.heap.alloc_string(&s);
    let frame = ctx.task.call_stack.last_mut().unwrap();
    frame.registers[r_dst as usize] = Value::Ref(href);
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_convert(ctx: &mut ExecContext<'_>, r_dst: u16, r_src: u16) -> ExecutionResult {
    // Placeholder: just copy value (full conversion needs type system from Phase 19)
    let frame = ctx.task.call_stack.last_mut().unwrap();
    frame.registers[r_dst as usize] = frame.registers[r_src as usize];
    ExecutionResult::Continue
}

// ── Strings ────────────────────────────────────────────────────

#[inline]
pub(super) fn exec_str_concat(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    r_a: u16,
    r_b: u16,
) -> ExecutionResult {
    let frame = ctx.task.call_stack.last().unwrap();
    let href_a = helpers::extract_ref(&frame.registers[r_a as usize]);
    let href_b = helpers::extract_ref(&frame.registers[r_b as usize]);
    let sa = match ctx.heap.read_string(href_a) {
        Ok(s) => s.to_string(),
        Err(_) => return ExecutionResult::Crash("StrConcat: left operand not a string".into()),
    };
    let sb = match ctx.heap.read_string(href_b) {
        Ok(s) => s.to_string(),
        Err(_) => return ExecutionResult::Crash("StrConcat: right operand not a string".into()),
    };
    let result = format!("{}{}", sa, sb);
    let href = ctx.heap.alloc_string(&result);
    let frame = ctx.task.call_stack.last_mut().unwrap();
    frame.registers[r_dst as usize] = Value::Ref(href);
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_str_build(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    count: u16,
    r_base: u16,
) -> ExecutionResult {
    let mut parts = Vec::with_capacity(count as usize);
    {
        let frame = ctx.task.call_stack.last().unwrap();
        for i in 0..count as usize {
            let href = helpers::extract_ref(&frame.registers[r_base as usize + i]);
            match ctx.heap.read_string(href) {
                Ok(s) => parts.push(s.to_string()),
                Err(_) => {
                    return ExecutionResult::Crash(format!(
                        "StrBuild: argument {} not a string",
                        i
                    ));
                }
            }
        }
    }
    let result = parts.concat();
    let href = ctx.heap.alloc_string(&result);
    let frame = ctx.task.call_stack.last_mut().unwrap();
    frame.registers[r_dst as usize] = Value::Ref(href);
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_str_len(ctx: &mut ExecContext<'_>, r_dst: u16, r_str: u16) -> ExecutionResult {
    let frame = ctx.task.call_stack.last().unwrap();
    let href = helpers::extract_ref(&frame.registers[r_str as usize]);
    let len = match ctx.heap.read_string(href) {
        Ok(s) => s.chars().count() as i64,
        Err(_) => return ExecutionResult::Crash("StrLen: not a string".into()),
    };
    let frame = ctx.task.call_stack.last_mut().unwrap();
    frame.registers[r_dst as usize] = Value::Int(len);
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_s2i(ctx: &mut ExecContext<'_>, r_dst: u16, r_src: u16) -> ExecutionResult {
    let frame = ctx.task.call_stack.last().unwrap();
    let href = helpers::extract_ref(&frame.registers[r_src as usize]);
    let s = match ctx.heap.read_string(href) {
        Ok(s) => s.to_string(),
        Err(_) => return ExecutionResult::Crash("S2i: source is not a string".into()),
    };
    let v: i64 = match s.trim().parse() {
        Ok(n) => n,
        Err(_) => return ExecutionResult::Crash(format!("S2i: cannot parse '{}' as int", s)),
    };
    let frame = ctx.task.call_stack.last_mut().unwrap();
    frame.registers[r_dst as usize] = Value::Int(v);
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_s2f(ctx: &mut ExecContext<'_>, r_dst: u16, r_src: u16) -> ExecutionResult {
    let frame = ctx.task.call_stack.last().unwrap();
    let href = helpers::extract_ref(&frame.registers[r_src as usize]);
    let s = match ctx.heap.read_string(href) {
        Ok(s) => s.to_string(),
        Err(_) => return ExecutionResult::Crash("S2f: source is not a string".into()),
    };
    let v: f64 = match s.trim().parse() {
        Ok(n) => n,
        Err(_) => return ExecutionResult::Crash(format!("S2f: cannot parse '{}' as float", s)),
    };
    let frame = ctx.task.call_stack.last_mut().unwrap();
    frame.registers[r_dst as usize] = Value::Float(v);
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_s2b(ctx: &mut ExecContext<'_>, r_dst: u16, r_src: u16) -> ExecutionResult {
    let frame = ctx.task.call_stack.last().unwrap();
    let href = helpers::extract_ref(&frame.registers[r_src as usize]);
    let s = match ctx.heap.read_string(href) {
        Ok(s) => s.to_string(),
        Err(_) => return ExecutionResult::Crash("S2b: source is not a string".into()),
    };
    let v: bool = match s.trim() {
        "true" => true,
        "false" => false,
        other => return ExecutionResult::Crash(format!("S2b: cannot parse '{}' as bool", other)),
    };
    let frame = ctx.task.call_stack.last_mut().unwrap();
    frame.registers[r_dst as usize] = Value::Bool(v);
    ExecutionResult::Continue
}

// ── String utilities ───────────────────────────────────────────

#[inline]
pub(super) fn exec_str_trim(ctx: &mut ExecContext<'_>, r_dst: u16, r_src: u16) -> ExecutionResult {
    let frame = ctx.task.call_stack.last().unwrap();
    let href = helpers::extract_ref(&frame.registers[r_src as usize]);
    let result = match ctx.heap.read_string(href) {
        Ok(s) => s.trim().to_string(),
        Err(_) => return ExecutionResult::Crash("StrTrim: not a string".into()),
    };
    let new_href = ctx.heap.alloc_string(&result);
    let frame = ctx.task.call_stack.last_mut().unwrap();
    frame.registers[r_dst as usize] = Value::Ref(new_href);
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_str_to_upper(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    r_src: u16,
) -> ExecutionResult {
    let frame = ctx.task.call_stack.last().unwrap();
    let href = helpers::extract_ref(&frame.registers[r_src as usize]);
    let result = match ctx.heap.read_string(href) {
        Ok(s) => s.to_ascii_uppercase(),
        Err(_) => return ExecutionResult::Crash("StrToUpper: not a string".into()),
    };
    let new_href = ctx.heap.alloc_string(&result);
    let frame = ctx.task.call_stack.last_mut().unwrap();
    frame.registers[r_dst as usize] = Value::Ref(new_href);
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_str_to_lower(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    r_src: u16,
) -> ExecutionResult {
    let frame = ctx.task.call_stack.last().unwrap();
    let href = helpers::extract_ref(&frame.registers[r_src as usize]);
    let result = match ctx.heap.read_string(href) {
        Ok(s) => s.to_ascii_lowercase(),
        Err(_) => return ExecutionResult::Crash("StrToLower: not a string".into()),
    };
    let new_href = ctx.heap.alloc_string(&result);
    let frame = ctx.task.call_stack.last_mut().unwrap();
    frame.registers[r_dst as usize] = Value::Ref(new_href);
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_str_starts_with(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    r_str: u16,
    r_prefix: u16,
) -> ExecutionResult {
    let frame = ctx.task.call_stack.last().unwrap();
    let href_s = helpers::extract_ref(&frame.registers[r_str as usize]);
    let href_p = helpers::extract_ref(&frame.registers[r_prefix as usize]);
    let s = match ctx.heap.read_string(href_s) {
        Ok(s) => s.to_string(),
        Err(_) => return ExecutionResult::Crash("StrStartsWith: string not a string".into()),
    };
    let prefix = match ctx.heap.read_string(href_p) {
        Ok(s) => s.to_string(),
        Err(_) => return ExecutionResult::Crash("StrStartsWith: prefix not a string".into()),
    };
    let result = s.starts_with(prefix.as_str());
    let frame = ctx.task.call_stack.last_mut().unwrap();
    frame.registers[r_dst as usize] = Value::Bool(result);
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_str_ends_with(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    r_str: u16,
    r_suffix: u16,
) -> ExecutionResult {
    let frame = ctx.task.call_stack.last().unwrap();
    let href_s = helpers::extract_ref(&frame.registers[r_str as usize]);
    let href_sf = helpers::extract_ref(&frame.registers[r_suffix as usize]);
    let s = match ctx.heap.read_string(href_s) {
        Ok(s) => s.to_string(),
        Err(_) => return ExecutionResult::Crash("StrEndsWith: string not a string".into()),
    };
    let suffix = match ctx.heap.read_string(href_sf) {
        Ok(s) => s.to_string(),
        Err(_) => return ExecutionResult::Crash("StrEndsWith: suffix not a string".into()),
    };
    let result = s.ends_with(suffix.as_str());
    let frame = ctx.task.call_stack.last_mut().unwrap();
    frame.registers[r_dst as usize] = Value::Bool(result);
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_str_contains(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    r_str: u16,
    r_sub: u16,
) -> ExecutionResult {
    let frame = ctx.task.call_stack.last().unwrap();
    let href_s = helpers::extract_ref(&frame.registers[r_str as usize]);
    let href_sub = helpers::extract_ref(&frame.registers[r_sub as usize]);
    let s = match ctx.heap.read_string(href_s) {
        Ok(s) => s.to_string(),
        Err(_) => return ExecutionResult::Crash("StrContains: string not a string".into()),
    };
    let sub = match ctx.heap.read_string(href_sub) {
        Ok(s) => s.to_string(),
        Err(_) => return ExecutionResult::Crash("StrContains: substring not a string".into()),
    };
    let result = s.contains(sub.as_str());
    let frame = ctx.task.call_stack.last_mut().unwrap();
    frame.registers[r_dst as usize] = Value::Bool(result);
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_str_split(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    r_str: u16,
    r_sep: u16,
) -> ExecutionResult {
    let frame = ctx.task.call_stack.last().unwrap();
    let href_s = helpers::extract_ref(&frame.registers[r_str as usize]);
    let href_sep = helpers::extract_ref(&frame.registers[r_sep as usize]);
    let s = match ctx.heap.read_string(href_s) {
        Ok(s) => s.to_string(),
        Err(_) => return ExecutionResult::Crash("StrSplit: string not a string".into()),
    };
    let sep = match ctx.heap.read_string(href_sep) {
        Ok(s) => s.to_string(),
        Err(_) => return ExecutionResult::Crash("StrSplit: separator not a string".into()),
    };
    let parts: Vec<String> = s.split(sep.as_str()).map(|p| p.to_string()).collect();
    // Allocate string heap refs for all parts, then build the array
    let mut part_hrefs = Vec::with_capacity(parts.len());
    for part in &parts {
        let href = ctx.heap.alloc_string(part);
        part_hrefs.push(Value::Ref(href));
    }
    let arr_href = ctx.heap.alloc_array(ArrayDefaultKind::String.operand());
    if let Ok(crate::heap::HeapObject::Array { elements, .. }) = ctx.heap.get_object_mut(arr_href) {
        *elements = part_hrefs;
    }
    let frame = ctx.task.call_stack.last_mut().unwrap();
    frame.registers[r_dst as usize] = Value::Ref(arr_href);
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_str_replace(
    ctx: &mut ExecContext<'_>,
    r_dst: u16,
    r_str: u16,
    r_from: u16,
    r_to: u16,
) -> ExecutionResult {
    let frame = ctx.task.call_stack.last().unwrap();
    let href_s = helpers::extract_ref(&frame.registers[r_str as usize]);
    let href_from = helpers::extract_ref(&frame.registers[r_from as usize]);
    let href_to = helpers::extract_ref(&frame.registers[r_to as usize]);
    let s = match ctx.heap.read_string(href_s) {
        Ok(s) => s.to_string(),
        Err(_) => return ExecutionResult::Crash("StrReplace: string not a string".into()),
    };
    let from = match ctx.heap.read_string(href_from) {
        Ok(s) => s.to_string(),
        Err(_) => return ExecutionResult::Crash("StrReplace: 'from' not a string".into()),
    };
    let to = match ctx.heap.read_string(href_to) {
        Ok(s) => s.to_string(),
        Err(_) => return ExecutionResult::Crash("StrReplace: 'to' not a string".into()),
    };
    let result = s.replace(from.as_str(), to.as_str());
    let new_href = ctx.heap.alloc_string(&result);
    let frame = ctx.task.call_stack.last_mut().unwrap();
    frame.registers[r_dst as usize] = Value::Ref(new_href);
    ExecutionResult::Continue
}

// ── Boxing ─────────────────────────────────────────────────────

#[inline]
pub(super) fn exec_box(ctx: &mut ExecContext<'_>, r_dst: u16, r_val: u16) -> ExecutionResult {
    let frame = ctx.task.call_stack.last().unwrap();
    let val = frame.registers[r_val as usize];
    let href = ctx.heap.alloc_boxed(val);
    let frame = ctx.task.call_stack.last_mut().unwrap();
    frame.registers[r_dst as usize] = Value::Ref(href);
    ExecutionResult::Continue
}

#[inline]
pub(super) fn exec_unbox(ctx: &mut ExecContext<'_>, r_dst: u16, r_boxed: u16) -> ExecutionResult {
    let frame = ctx.task.call_stack.last().unwrap();
    let href = helpers::extract_ref(&frame.registers[r_boxed as usize]);
    match ctx.heap.get_object(href) {
        Ok(crate::heap::HeapObject::Boxed(val)) => {
            let val = *val;
            let frame = ctx.task.call_stack.last_mut().unwrap();
            frame.registers[r_dst as usize] = val;
            ExecutionResult::Continue
        }
        _ => ExecutionResult::Crash("Unbox: not a boxed value".into()),
    }
}
