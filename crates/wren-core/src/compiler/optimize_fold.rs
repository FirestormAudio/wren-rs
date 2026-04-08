//! Constant folding and strength reduction pass.
//!
//! Evaluates `Constant(a) Constant(b) Call1(op)` at compile-time for
//! arithmetic, comparison, and bitwise operations on numbers.  Also
//! performs strength reduction (e.g. `x * 2` → `x + x`).

use crate::compiler::Instruction;
use crate::value::Value;
use wren_syntax::span::Span;

use super::optimize::{adjust_jumps_after_removal, collect_jump_targets};

/// Fold `Constant(a) Constant(b) CallN(op)` into a single `Constant(result)`.
///
/// Also performs strength reduction:
/// - `Constant(2) Call1(*)` → duplicate + `Call1(+)` (x * 2 → x + x)
///
/// Only folds operations on `Value::Number` where the result is well-defined
/// (e.g., no division by zero producing Infinity or NaN is intentionally kept
/// as-is since Wren allows those values).
pub(crate) fn constant_fold(
    bytecode: &mut Vec<Instruction>,
    constants: &mut Vec<Value>,
    source_spans: &mut Vec<Span>,
    intern: &dyn Fn(&str) -> u32,
) {
    let targets = collect_jump_targets(bytecode);

    // Pre-intern the method symbols we care about.
    let sym_add = intern("+(_)") as u16;
    let sym_sub = intern("-(_)") as u16;
    let sym_mul = intern("*(_)") as u16;
    let sym_div = intern("/(_)") as u16;
    let sym_mod = intern("%(_)") as u16;
    let sym_lt = intern("<(_)") as u16;
    let sym_gt = intern(">(_)") as u16;
    let sym_le = intern("<=(_)") as u16;
    let sym_ge = intern(">=(_)") as u16;
    let sym_eq = intern("==(_)") as u16;
    let sym_ne = intern("!=(_)") as u16;
    let sym_bw_and = intern("&(_)") as u16;
    let sym_bw_or = intern("|(_)") as u16;
    let sym_bw_xor = intern("^(_)") as u16;
    let sym_lsh = intern("<<(_)") as u16;
    let sym_rsh = intern(">>(_)") as u16;
    let sym_negate = intern("-") as u16;
    let sym_bw_not = intern("~") as u16;

    let mut i = 0;
    while i + 2 < bytecode.len() {
        // ── Unary constant folding: Constant(a) Call0(op) ──
        if i + 1 < bytecode.len() {
            // Skip if the instruction to be removed is a jump target.
            if !targets.contains(&(i + 1)) {
                if let Instruction::Constant(ci) = bytecode[i] {
                    if let Some(Value::Number(a)) = constants.get(ci as usize) {
                        let a = *a;
                        if let Instruction::Call0(sym) = bytecode[i + 1] {
                            let folded = if sym == sym_negate {
                                Some(Value::Number(-a))
                            } else if sym == sym_bw_not {
                                Some(Value::Number(!(a as u32) as f64))
                            } else {
                                None
                            };
                            if let Some(result) = folded {
                                let result_idx = push_or_dedup_constant(constants, result);
                                let span = source_spans[i];
                                bytecode[i] = Instruction::Constant(result_idx);
                                bytecode.remove(i + 1);
                                source_spans.remove(i + 1);
                                source_spans[i] = span;
                                adjust_jumps_after_removal(bytecode, i + 1, 1);
                                // Don't advance — re-check in case we can fold again.
                                continue;
                            }
                        }
                    }
                }
            }
        }

        // ── Binary constant folding: Constant(a) Constant(b) Call1(op) ──
        // Skip if any of the instructions to be removed are jump targets.
        if !targets.contains(&(i + 1)) && !targets.contains(&(i + 2)) {
            if let (Instruction::Constant(ci_a), Instruction::Constant(ci_b)) =
                (bytecode[i], bytecode[i + 1])
            {
                if let (Some(Value::Number(a)), Some(Value::Number(b))) =
                    (constants.get(ci_a as usize), constants.get(ci_b as usize))
                {
                    let a = *a;
                    let b = *b;

                    if let Instruction::Call1(sym) = bytecode[i + 2] {
                        let folded = fold_binary_num(
                            a, b, sym, sym_add, sym_sub, sym_mul, sym_div, sym_mod, sym_lt, sym_gt,
                            sym_le, sym_ge, sym_eq, sym_ne, sym_bw_and, sym_bw_or, sym_bw_xor,
                            sym_lsh, sym_rsh,
                        );
                        if let Some(result) = folded {
                            let result_idx = push_or_dedup_constant(constants, result);
                            let span = source_spans[i];
                            bytecode[i] = Instruction::Constant(result_idx);
                            bytecode.remove(i + 2);
                            source_spans.remove(i + 2);
                            bytecode.remove(i + 1);
                            source_spans.remove(i + 1);
                            source_spans[i] = span;
                            adjust_jumps_after_removal(bytecode, i + 1, 2);
                            continue;
                        }
                    }
                }
            }
        } // end if !targets.contains (binary constant folding)

        // ── Strength reduction: expr Constant(2) Call1(*) → Dup Call1(+) ──
        if i + 1 < bytecode.len() {
            if let Instruction::Constant(ci) = bytecode[i] {
                if let Some(Value::Number(n)) = constants.get(ci as usize) {
                    if *n == 2.0 {
                        if let Some(Instruction::Call1(sym)) = bytecode.get(i + 1) {
                            if *sym == sym_mul {
                                // Replace Constant(2), Call1(*) with Dup, Call1(+)
                                // This turns `x * 2` into `x + x` — one less constant load
                                // and addition is often faster than multiplication.
                                bytecode[i] = Instruction::Dup;
                                bytecode[i + 1] = Instruction::Call1(sym_add);
                                // Don't advance — Dup+Call1 can't fold further but
                                // we want the pointer to move past naturally.
                            }
                        }
                    }
                }
            }
        }

        i += 1;
    }

    // Handle remaining unary folds at the end of bytecode
    if bytecode.len() >= 2 {
        let last = bytecode.len() - 1;
        if let Instruction::Constant(ci) = bytecode[last - 1] {
            if let Some(Value::Number(a)) = constants.get(ci as usize) {
                let a = *a;
                if let Instruction::Call0(sym) = bytecode[last] {
                    let folded = if sym == sym_negate {
                        Some(Value::Number(-a))
                    } else if sym == sym_bw_not {
                        Some(Value::Number(!(a as u32) as f64))
                    } else {
                        None
                    };
                    if let Some(result) = folded {
                        let result_idx = push_or_dedup_constant(constants, result);
                        let span = source_spans[last - 1];
                        bytecode[last - 1] = Instruction::Constant(result_idx);
                        bytecode.remove(last);
                        source_spans.remove(last);
                        source_spans[last - 1] = span;
                    }
                }
            }
        }
    }
}

/// Evaluate a binary numeric operation at compile time.
#[allow(clippy::too_many_arguments)]
fn fold_binary_num(
    a: f64,
    b: f64,
    sym: u16,
    sym_add: u16,
    sym_sub: u16,
    sym_mul: u16,
    sym_div: u16,
    sym_mod: u16,
    sym_lt: u16,
    sym_gt: u16,
    sym_le: u16,
    sym_ge: u16,
    sym_eq: u16,
    sym_ne: u16,
    sym_bw_and: u16,
    sym_bw_or: u16,
    sym_bw_xor: u16,
    sym_lsh: u16,
    sym_rsh: u16,
) -> Option<Value> {
    if sym == sym_add {
        Some(Value::Number(a + b))
    } else if sym == sym_sub {
        Some(Value::Number(a - b))
    } else if sym == sym_mul {
        Some(Value::Number(a * b))
    } else if sym == sym_div {
        // Keep division as-is if divisor is 0 — Wren produces Infinity/NaN.
        // Those are valid Wren values so folding is still correct.
        Some(Value::Number(a / b))
    } else if sym == sym_mod {
        Some(Value::Number(a % b))
    } else if sym == sym_lt {
        Some(if a < b { Value::True } else { Value::False })
    } else if sym == sym_gt {
        Some(if a > b { Value::True } else { Value::False })
    } else if sym == sym_le {
        Some(if a <= b { Value::True } else { Value::False })
    } else if sym == sym_ge {
        Some(if a >= b { Value::True } else { Value::False })
    } else if sym == sym_eq {
        // Use Wren's equality: NaN != NaN
        Some(if a == b { Value::True } else { Value::False })
    } else if sym == sym_ne {
        Some(if a != b { Value::True } else { Value::False })
    } else if sym == sym_bw_and {
        Some(Value::Number(((a as u32) & (b as u32)) as f64))
    } else if sym == sym_bw_or {
        Some(Value::Number(((a as u32) | (b as u32)) as f64))
    } else if sym == sym_bw_xor {
        Some(Value::Number(((a as u32) ^ (b as u32)) as f64))
    } else if sym == sym_lsh {
        Some(Value::Number(((a as u32) << (b as u32)) as f64))
    } else if sym == sym_rsh {
        Some(Value::Number(((a as u32) >> (b as u32)) as f64))
    } else {
        None
    }
}

/// Add a constant, deduplicating numbers and booleans.
fn push_or_dedup_constant(constants: &mut Vec<Value>, value: Value) -> u16 {
    for (i, existing) in constants.iter().enumerate() {
        match (&value, existing) {
            (Value::Number(a), Value::Number(b)) if a.to_bits() == b.to_bits() => return i as u16,
            (Value::True, Value::True)
            | (Value::False, Value::False)
            | (Value::Null, Value::Null) => return i as u16,
            _ => {}
        }
    }
    constants.push(value);
    (constants.len() - 1) as u16
}
