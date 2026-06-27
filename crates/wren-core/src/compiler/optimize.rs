//! Bytecode optimization passes.
//!
//! Runs after code generation to improve bytecode quality without
//! changing semantics. Currently implements:
//!
//! 1. **Constant folding** – evaluate `Constant(a) Constant(b) Call1(op)` at
//!    compile-time for arithmetic, comparison, and bitwise operations on numbers.
//!
//! 2. **Strength reduction** – replace `x * 2` with `x + x`, etc.
//!
//! 3. **Peephole optimization** – simplify short instruction sequences:
//!    - `LoadLocal(n)` immediately followed by `Pop` → elide both.
//!    - `Null Pop` → elide both.
//!    - `True/False Pop` → elide both.
//!    - Double `Pop` sequences after returns → elide.
//!
//! 4. **Dead code elimination** – remove unreachable instructions after
//!    unconditional `Return` (up to the next jump target).

use std::collections::BTreeSet;

use crate::compiler::Instruction;
use crate::value::Value;
use wren_syntax::span::Span;

use super::optimize_fold::constant_fold;

/// Run all optimization passes on the given bytecode.
///
/// `method_symbols` maps method names to symbol IDs so the optimizer can
/// recognize arithmetic operators. The caller (Compiler) provides a closure
/// that interns method names.
pub(crate) fn optimize(
    bytecode: &mut Vec<Instruction>,
    constants: &mut Vec<Value>,
    source_spans: &mut Vec<Span>,
    intern: &dyn Fn(&str) -> u32,
) {
    #[cfg(feature = "debug")]
    if crate::vm::debug::is_attached() {
        return;
    }
    log::trace!(
        "optimize: entry {} instructions, {} constants",
        bytecode.len(),
        constants.len()
    );
    // Run constant folding + strength reduction (may change length)
    constant_fold(bytecode, constants, source_spans, intern);

    // Peephole operates on the folded output
    peephole(bytecode, source_spans);

    // Fuse common instruction pairs into superinstructions
    superinstruction_fusion(bytecode, source_spans);

    // Dead-code elimination last (relies on stable jump targets)
    dead_code_elimination(bytecode, source_spans);
    log::trace!("optimize: exit {} instructions", bytecode.len());
}

/// Optimization pass tailored for function/method bodies.
///
/// Method bodies contain complex control flow (if/else, loops, short-circuit
/// operators) with jump instructions. We restrict the passes to those that
/// properly handle jump targets to avoid corrupting control flow.
pub(crate) fn optimize_function_body(
    bytecode: &mut Vec<Instruction>,
    constants: &mut Vec<Value>,
    source_spans: &mut Vec<Span>,
    intern: &dyn Fn(&str) -> u32,
) {
    #[cfg(feature = "debug")]
    if crate::vm::debug::is_attached() {
        return;
    }
    log::trace!(
        "optimize_function_body: entry {} instructions",
        bytecode.len()
    );
    // Escape analysis + scalar replacement: replace non-escaping allocations
    // with scalar locals. Runs first so that subsequent passes can further
    // optimize the resulting LoadLocal/StoreLocal instructions.
    {
        use crate::compiler::escape_analysis::analyze_escapes;
        let sites = analyze_escapes(bytecode);
        let non_escaping: Vec<_> = sites.into_iter().filter(|s| !s.escapes).collect();
        if !non_escaping.is_empty() {
            // Use a conservative estimate for next_local_slot: scan bytecode
            // for the highest StoreLocal/LoadLocal slot and add 1.
            let max_slot = bytecode
                .iter()
                .filter_map(|i| match i {
                    Instruction::LoadLocal(s) | Instruction::StoreLocal(s) => Some(*s),
                    _ => None,
                })
                .max()
                .unwrap_or(0);
            let next_slot = max_slot.saturating_add(1);
            super::scalar_replacement::apply_scalar_replacement(
                bytecode,
                source_spans,
                &non_escaping,
                next_slot,
            );
        }
    }

    // Constant folding + strength reduction (respects jump targets).
    constant_fold(bytecode, constants, source_spans, intern);

    // Peephole optimization (respects jump targets).
    peephole(bytecode, source_spans);

    // Superinstruction fusion (re-collects jump targets each iteration).
    superinstruction_fusion(bytecode, source_spans);

    // Dead code elimination (re-collects jump targets each iteration).
    dead_code_elimination(bytecode, source_spans);
    log::trace!(
        "optimize_function_body: exit {} instructions",
        bytecode.len()
    );
}

// ─── Peephole Optimization ──────────────────────────────────────────────────

/// Simplify short instruction sequences.
fn peephole(bytecode: &mut Vec<Instruction>, source_spans: &mut Vec<Span>) {
    let targets = collect_jump_targets(bytecode);

    let mut i = 0;
    while i + 1 < bytecode.len() {
        // Never remove an instruction that is a jump target — another path
        // may reach it directly, and removing it would corrupt control flow.
        if targets.contains(&i) || targets.contains(&(i + 1)) {
            i += 1;
            continue;
        }

        let cur = bytecode[i];
        let next = bytecode[i + 1];

        let elide = match (cur, next) {
            // Push then immediately pop → both are dead.
            (Instruction::LoadLocal(_), Instruction::Pop) => true,
            (Instruction::LoadUpvalue(_), Instruction::Pop) => true,
            (Instruction::LoadFieldThis(_), Instruction::Pop) => true,
            (Instruction::Null, Instruction::Pop) => true,
            (Instruction::True, Instruction::Pop) => true,
            (Instruction::False, Instruction::Pop) => true,
            (Instruction::Constant(_), Instruction::Pop) => true,
            (Instruction::Dup, Instruction::Pop) => true,
            _ => false,
        };

        if elide {
            bytecode.remove(i + 1);
            source_spans.remove(i + 1);
            bytecode.remove(i);
            source_spans.remove(i);
            // Removing instructions can invalidate jump offsets.
            adjust_jumps_after_removal(bytecode, i, 2);
            // Re-check from same position (might have created new pattern)
            continue;
        }

        i += 1;
    }
}

/// After removing `count` instructions starting at `removed_at`, adjust all
/// jump/loop offsets that cross the removal point.
pub(crate) fn adjust_jumps_after_removal(
    bytecode: &mut [Instruction],
    removed_at: usize,
    count: usize,
) {
    for (idx, instr) in bytecode.iter_mut().enumerate() {
        match instr {
            Instruction::Jump(ref mut offset) => {
                let target = idx + 1 + *offset as usize;
                if idx < removed_at && target > removed_at {
                    // Jump crosses removal — shrink offset
                    *offset = offset.saturating_sub(count as u16);
                } else if idx >= removed_at && target > removed_at {
                    // Both after removal — offset unchanged
                }
            }
            Instruction::JumpIf(ref mut offset)
            | Instruction::And(ref mut offset)
            | Instruction::Or(ref mut offset) => {
                let target = idx + 1 + *offset as usize;
                if idx < removed_at && target > removed_at {
                    *offset = offset.saturating_sub(count as u16);
                }
            }
            Instruction::Loop(ref mut offset) => {
                // Loop jumps backward: target = idx - offset
                let target = idx.saturating_sub(*offset as usize);
                if idx >= removed_at && target < removed_at {
                    *offset = offset.saturating_sub(count as u16);
                }
            }
            _ => {}
        }
    }
}

// ─── Dead Code Elimination ──────────────────────────────────────────────────

// ─── Superinstruction Fusion ────────────────────────────────────────────────

/// Fuse common two-instruction sequences into single superinstructions.
///
/// Each superinstruction eliminates one instruction-dispatch cycle.
/// The pass respects jump targets — two instructions are never fused if the
/// second one is a jump destination, since control could arrive at the second
/// instruction without executing the first.
fn superinstruction_fusion(bytecode: &mut Vec<Instruction>, source_spans: &mut Vec<Span>) {
    let mut i = 0;
    while i + 1 < bytecode.len() {
        // Re-collect jump targets each iteration so we don't use stale indices
        // after a previous fusion shifted instructions.
        let targets = collect_jump_targets(bytecode);

        // Never fuse if the second instruction is a jump target.
        if targets.contains(&(i + 1)) {
            i += 1;
            continue;
        }

        let cur = bytecode[i];
        let next = bytecode[i + 1];

        let fused: Option<Instruction> = match (cur, next) {
            // Null + Return → NullReturn
            (Instruction::Null, Instruction::Return) => Some(Instruction::NullReturn),
            // LoadLocal(slot) + Call0(sym) → LoadLocalCall0(slot, sym)
            (Instruction::LoadLocal(slot), Instruction::Call0(sym)) => {
                Some(Instruction::LoadLocalCall0(slot, sym))
            }
            // LoadLocal(slot) + Call1(sym) → LoadLocalCall1(slot, sym)
            (Instruction::LoadLocal(slot), Instruction::Call1(sym)) => {
                Some(Instruction::LoadLocalCall1(slot, sym))
            }
            // LoadLocal(slot) + Call2(sym) → LoadLocalCall2(slot, sym)
            (Instruction::LoadLocal(slot), Instruction::Call2(sym)) => {
                Some(Instruction::LoadLocalCall2(slot, sym))
            }
            // LoadLocal(0) + LoadFieldThis(f) → LoadThisFieldThis(f)
            (Instruction::LoadLocal(0), Instruction::LoadFieldThis(f)) => {
                Some(Instruction::LoadThisFieldThis(f))
            }
            // StoreFieldThis(f) + Pop → StoreFieldThisPop(f)
            (Instruction::StoreFieldThis(f), Instruction::Pop) => {
                Some(Instruction::StoreFieldThisPop(f))
            }
            // LoadFieldThis(f) + Return → LoadFieldThisReturn(f)
            (Instruction::LoadFieldThis(f), Instruction::Return) => {
                Some(Instruction::LoadFieldThisReturn(f))
            }
            _ => None,
        };

        if let Some(super_instr) = fused {
            bytecode[i] = super_instr;
            bytecode.remove(i + 1);
            source_spans.remove(i + 1);
            adjust_jumps_after_removal(bytecode, i + 1, 1);
            // Don't advance — the replacement might enable further fusion.
            continue;
        }

        i += 1;
    }
}

// ─── Dead Code Elimination ──────────────────────────────────────────────────

/// Remove unreachable instructions after unconditional `Return`.
///
/// Instructions between a `Return` and the next jump target (or end of
/// bytecode) are dead and can be safely removed.
fn dead_code_elimination(bytecode: &mut Vec<Instruction>, source_spans: &mut Vec<Span>) {
    let mut i = 0;
    while i < bytecode.len() {
        // Re-collect jump targets each iteration so we don't use stale indices
        // after a previous removal shifted instructions.
        let targets = collect_jump_targets(bytecode);

        if matches!(
            bytecode[i],
            Instruction::Return | Instruction::NullReturn | Instruction::LoadFieldThisReturn(_)
        ) {
            // Remove all instructions after this Return until a jump target or end.
            let start = i + 1;
            let mut end = start;
            while end < bytecode.len() && !targets.contains(&end) {
                end += 1;
            }
            if end > start {
                let removed_count = end - start;
                bytecode.drain(start..end);
                source_spans.drain(start..end);
                // Adjust jumps
                for _ in 0..removed_count {
                    adjust_jumps_after_removal(bytecode, start, 1);
                }
                // Don't advance i — re-scan from same position
                continue;
            }
        }
        i += 1;
    }
}

/// Collect all indices that are jump targets (i.e. instructions that some
/// jump/loop instruction jumps to).
pub(crate) fn collect_jump_targets(bytecode: &[Instruction]) -> BTreeSet<usize> {
    let mut targets = BTreeSet::new();
    for (i, instr) in bytecode.iter().enumerate() {
        match instr {
            Instruction::Jump(offset)
            | Instruction::JumpIf(offset)
            | Instruction::And(offset)
            | Instruction::Or(offset) => {
                let target = i + 1 + *offset as usize;
                targets.insert(target);
            }
            Instruction::Loop(offset) => {
                let target = i.saturating_sub(*offset as usize);
                targets.insert(target);
            }
            _ => {}
        }
    }
    targets
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compiler::Instruction;
    use wren_syntax::span::Span;

    fn dummy_span() -> Span {
        Span::point(0)
    }

    fn dummy_intern(name: &str) -> u32 {
        // Simple deterministic hash for testing
        match name {
            "+(_)" => 1,
            "-(_)" => 2,
            "*(_)" => 3,
            "/(_)" => 4,
            "%(_)" => 5,
            "<(_)" => 6,
            ">(_)" => 7,
            "<=(_)" => 8,
            ">=(_)" => 9,
            "==(_)" => 10,
            "!=(_)" => 11,
            "&(_)" => 12,
            "|(_)" => 13,
            "^(_)" => 14,
            "<<(_)" => 15,
            ">>(_)" => 16,
            "-" => 17,
            "~" => 18,
            _ => 999,
        }
    }

    #[test]
    fn test_constant_fold_addition() {
        let mut bytecode = vec![
            Instruction::Constant(0),
            Instruction::Constant(1),
            Instruction::Call1(1), // +(_)
            Instruction::Return,
        ];
        let mut constants = vec![Value::Number(3.0), Value::Number(4.0)];
        let mut spans = vec![dummy_span(); bytecode.len()];

        constant_fold(&mut bytecode, &mut constants, &mut spans, &dummy_intern);

        // Should fold to Constant(7.0) + Return
        assert_eq!(bytecode.len(), 2);
        if let Instruction::Constant(idx) = bytecode[0] {
            assert_eq!(constants[idx as usize], Value::Number(7.0));
        } else {
            panic!("Expected Constant instruction");
        }
    }

    #[test]
    fn test_constant_fold_comparison() {
        let mut bytecode = vec![
            Instruction::Constant(0),
            Instruction::Constant(1),
            Instruction::Call1(6), // <(_)
            Instruction::Return,
        ];
        let mut constants = vec![Value::Number(3.0), Value::Number(4.0)];
        let mut spans = vec![dummy_span(); bytecode.len()];

        constant_fold(&mut bytecode, &mut constants, &mut spans, &dummy_intern);

        assert_eq!(bytecode.len(), 2);
        // 3 < 4 should fold to True
        assert!(
            matches!(bytecode[0], Instruction::Constant(idx) if constants[idx as usize] == Value::True)
        );
    }

    #[test]
    fn test_constant_fold_negation() {
        let mut bytecode = vec![
            Instruction::Constant(0),
            Instruction::Call0(17), // - (negate)
            Instruction::Return,
        ];
        let mut constants = vec![Value::Number(42.0)];
        let mut spans = vec![dummy_span(); bytecode.len()];

        constant_fold(&mut bytecode, &mut constants, &mut spans, &dummy_intern);

        assert_eq!(bytecode.len(), 2);
        if let Instruction::Constant(idx) = bytecode[0] {
            assert_eq!(constants[idx as usize], Value::Number(-42.0));
        } else {
            panic!("Expected Constant instruction");
        }
    }

    #[test]
    fn test_constant_fold_bitwise_not() {
        let mut bytecode = vec![
            Instruction::Constant(0),
            Instruction::Call0(18), // ~ (bitwise not)
            Instruction::Return,
        ];
        let mut constants = vec![Value::Number(0.0)];
        let mut spans = vec![dummy_span(); bytecode.len()];

        constant_fold(&mut bytecode, &mut constants, &mut spans, &dummy_intern);

        assert_eq!(bytecode.len(), 2);
        if let Instruction::Constant(idx) = bytecode[0] {
            // ~0 in u32 = 4294967295
            assert_eq!(constants[idx as usize], Value::Number(4294967295.0));
        } else {
            panic!("Expected Constant instruction");
        }
    }

    #[test]
    fn test_strength_reduction_multiply_by_2() {
        let mut bytecode = vec![
            Instruction::LoadLocal(1),
            Instruction::Constant(0), // 2.0
            Instruction::Call1(3),    // *(_)
            Instruction::Return,
        ];
        let mut constants = vec![Value::Number(2.0)];
        let mut spans = vec![dummy_span(); bytecode.len()];

        constant_fold(&mut bytecode, &mut constants, &mut spans, &dummy_intern);

        // Should become: LoadLocal(1), Dup, Call1(+)
        assert_eq!(bytecode.len(), 4);
        assert!(matches!(bytecode[1], Instruction::Dup));
        assert!(matches!(bytecode[2], Instruction::Call1(1))); // +(_) = symbol 1
    }

    #[test]
    fn test_peephole_load_pop() {
        let mut bytecode = vec![
            Instruction::LoadLocal(1),
            Instruction::Pop,
            Instruction::Null,
            Instruction::Return,
        ];
        let mut spans = vec![dummy_span(); bytecode.len()];

        peephole(&mut bytecode, &mut spans);

        // LoadLocal + Pop should be removed
        assert_eq!(bytecode.len(), 2);
        assert!(matches!(bytecode[0], Instruction::Null));
        assert!(matches!(bytecode[1], Instruction::Return));
    }

    #[test]
    fn test_dead_code_elimination() {
        let mut bytecode = vec![
            Instruction::Null,
            Instruction::Return,
            Instruction::True,   // dead
            Instruction::Pop,    // dead
            Instruction::Null,   // dead
            Instruction::Return, // dead
        ];
        let mut spans = vec![dummy_span(); bytecode.len()];

        dead_code_elimination(&mut bytecode, &mut spans);

        assert_eq!(bytecode.len(), 2);
        assert!(matches!(bytecode[0], Instruction::Null));
        assert!(matches!(bytecode[1], Instruction::Return));
    }

    // ── Additional peephole tests ──────────────────────────────────

    #[test]
    fn test_peephole_null_pop() {
        let mut bytecode = vec![Instruction::Null, Instruction::Pop, Instruction::Return];
        let mut spans = vec![dummy_span(); bytecode.len()];
        peephole(&mut bytecode, &mut spans);
        assert_eq!(bytecode.len(), 1);
        assert!(matches!(bytecode[0], Instruction::Return));
    }

    #[test]
    fn test_peephole_true_pop() {
        let mut bytecode = vec![Instruction::True, Instruction::Pop, Instruction::Return];
        let mut spans = vec![dummy_span(); bytecode.len()];
        peephole(&mut bytecode, &mut spans);
        assert_eq!(bytecode.len(), 1);
        assert!(matches!(bytecode[0], Instruction::Return));
    }

    #[test]
    fn test_peephole_constant_pop() {
        let mut bytecode = vec![
            Instruction::Constant(5),
            Instruction::Pop,
            Instruction::Return,
        ];
        let mut spans = vec![dummy_span(); bytecode.len()];
        peephole(&mut bytecode, &mut spans);
        assert_eq!(bytecode.len(), 1);
        assert!(matches!(bytecode[0], Instruction::Return));
    }

    #[test]
    fn test_peephole_dup_pop() {
        let mut bytecode = vec![
            Instruction::LoadLocal(0),
            Instruction::Dup,
            Instruction::Pop,
            Instruction::Return,
        ];
        let mut spans = vec![dummy_span(); bytecode.len()];
        peephole(&mut bytecode, &mut spans);
        assert_eq!(bytecode.len(), 2);
        assert!(matches!(bytecode[0], Instruction::LoadLocal(0)));
        assert!(matches!(bytecode[1], Instruction::Return));
    }

    #[test]
    fn test_peephole_preserves_jump_target() {
        // The Pop at index 2 is a jump target — should NOT elide Null+Pop.
        let mut bytecode = vec![
            Instruction::Jump(1), // jumps to index 2
            Instruction::Null,
            Instruction::Pop, // jump target
            Instruction::Return,
        ];
        let mut spans = vec![dummy_span(); bytecode.len()];
        peephole(&mut bytecode, &mut spans);
        // All 4 instructions should remain (jump target not elided)
        assert_eq!(bytecode.len(), 4);
    }

    // ── Superinstruction fusion tests ──────────────────────────────

    #[test]
    fn test_fusion_null_return() {
        let mut bytecode = vec![Instruction::Null, Instruction::Return];
        let mut spans = vec![dummy_span(); bytecode.len()];
        superinstruction_fusion(&mut bytecode, &mut spans);
        assert_eq!(bytecode.len(), 1);
        assert!(matches!(bytecode[0], Instruction::NullReturn));
    }

    #[test]
    fn test_fusion_load_local_call0() {
        let mut bytecode = vec![
            Instruction::LoadLocal(3),
            Instruction::Call0(42),
            Instruction::Return,
        ];
        let mut spans = vec![dummy_span(); bytecode.len()];
        superinstruction_fusion(&mut bytecode, &mut spans);
        assert_eq!(bytecode.len(), 2);
        assert!(matches!(bytecode[0], Instruction::LoadLocalCall0(3, 42)));
    }

    #[test]
    fn test_fusion_load_local_call1() {
        let mut bytecode = vec![
            Instruction::LoadLocal(2),
            Instruction::Call1(10),
            Instruction::Return,
        ];
        let mut spans = vec![dummy_span(); bytecode.len()];
        superinstruction_fusion(&mut bytecode, &mut spans);
        assert_eq!(bytecode.len(), 2);
        assert!(matches!(bytecode[0], Instruction::LoadLocalCall1(2, 10)));
    }

    #[test]
    fn test_fusion_store_field_pop() {
        let mut bytecode = vec![
            Instruction::StoreFieldThis(5),
            Instruction::Pop,
            Instruction::Return,
        ];
        let mut spans = vec![dummy_span(); bytecode.len()];
        superinstruction_fusion(&mut bytecode, &mut spans);
        assert_eq!(bytecode.len(), 2);
        assert!(matches!(bytecode[0], Instruction::StoreFieldThisPop(5)));
    }

    #[test]
    fn test_fusion_load_field_return() {
        let mut bytecode = vec![Instruction::LoadFieldThis(7), Instruction::Return];
        let mut spans = vec![dummy_span(); bytecode.len()];
        superinstruction_fusion(&mut bytecode, &mut spans);
        assert_eq!(bytecode.len(), 1);
        assert!(matches!(bytecode[0], Instruction::LoadFieldThisReturn(7)));
    }

    #[test]
    fn test_fusion_load_this_field_this() {
        let mut bytecode = vec![
            Instruction::LoadLocal(0),
            Instruction::LoadFieldThis(3),
            Instruction::Return,
        ];
        let mut spans = vec![dummy_span(); bytecode.len()];
        superinstruction_fusion(&mut bytecode, &mut spans);
        // LoadLocal(0) + LoadFieldThis(3) → LoadThisFieldThis(3)
        assert_eq!(bytecode.len(), 2);
        assert!(matches!(bytecode[0], Instruction::LoadThisFieldThis(3)));
    }

    #[test]
    fn test_fusion_preserves_jump_target() {
        // Return at index 2 is a jump target — should NOT fuse Null+Return.
        let mut bytecode = vec![
            Instruction::Jump(1), // jumps to index 2
            Instruction::Null,
            Instruction::Return, // jump target
        ];
        let mut spans = vec![dummy_span(); bytecode.len()];
        superinstruction_fusion(&mut bytecode, &mut spans);
        assert_eq!(bytecode.len(), 3); // no fusion
    }

    // ── Additional DCE tests ───────────────────────────────────────

    #[test]
    fn test_dce_stops_at_jump_target() {
        // Dead code after return, but a jump target in the middle.
        let mut bytecode = vec![
            Instruction::Null,
            Instruction::Return,
            Instruction::True,         // dead
            Instruction::Jump(0),      // dead, but jump below targets index 4
            Instruction::LoadLocal(0), // jump target from Loop below — NOT dead
            Instruction::Loop(1),      // jumps back to index 4
        ];
        // Fix: we need the loop to actually target index 4
        // Loop(offset) jumps to idx - offset, so at idx=5: target = 5 - 1 = 4
        let mut spans = vec![dummy_span(); bytecode.len()];
        dead_code_elimination(&mut bytecode, &mut spans);
        // Should remove indices 2-3 (dead), keep 4-5 (jump target)
        assert_eq!(bytecode.len(), 4);
        assert!(matches!(bytecode[0], Instruction::Null));
        assert!(matches!(bytecode[1], Instruction::Return));
        assert!(matches!(bytecode[2], Instruction::LoadLocal(0)));
    }

    #[test]
    fn test_dce_null_return_superinstruction() {
        let mut bytecode = vec![
            Instruction::NullReturn,
            Instruction::True, // dead
            Instruction::Pop,  // dead
        ];
        let mut spans = vec![dummy_span(); bytecode.len()];
        dead_code_elimination(&mut bytecode, &mut spans);
        assert_eq!(bytecode.len(), 1);
        assert!(matches!(bytecode[0], Instruction::NullReturn));
    }

    #[test]
    fn test_dce_load_field_return_superinstruction() {
        let mut bytecode = vec![
            Instruction::LoadFieldThisReturn(2),
            Instruction::Null, // dead
            Instruction::Pop,  // dead
        ];
        let mut spans = vec![dummy_span(); bytecode.len()];
        dead_code_elimination(&mut bytecode, &mut spans);
        assert_eq!(bytecode.len(), 1);
        assert!(matches!(bytecode[0], Instruction::LoadFieldThisReturn(2)));
    }

    // ── Constant folding edge cases ────────────────────────────────

    #[test]
    fn test_constant_fold_division() {
        let mut bytecode = vec![
            Instruction::Constant(0),
            Instruction::Constant(1),
            Instruction::Call1(4), // /(_)
            Instruction::Return,
        ];
        let mut constants = vec![Value::Number(10.0), Value::Number(4.0)];
        let mut spans = vec![dummy_span(); bytecode.len()];
        constant_fold(&mut bytecode, &mut constants, &mut spans, &dummy_intern);
        assert_eq!(bytecode.len(), 2);
        if let Instruction::Constant(idx) = bytecode[0] {
            assert_eq!(constants[idx as usize], Value::Number(2.5));
        } else {
            panic!("Expected Constant");
        }
    }

    #[test]
    fn test_constant_fold_division_by_zero() {
        // Wren allows Infinity — should still fold.
        let mut bytecode = vec![
            Instruction::Constant(0),
            Instruction::Constant(1),
            Instruction::Call1(4), // /(_)
            Instruction::Return,
        ];
        let mut constants = vec![Value::Number(1.0), Value::Number(0.0)];
        let mut spans = vec![dummy_span(); bytecode.len()];
        constant_fold(&mut bytecode, &mut constants, &mut spans, &dummy_intern);
        assert_eq!(bytecode.len(), 2);
        if let Instruction::Constant(idx) = bytecode[0] {
            let val = constants[idx as usize];
            assert!(matches!(val, Value::Number(n) if n.is_infinite()));
        } else {
            panic!("Expected Constant");
        }
    }

    #[test]
    fn test_constant_fold_bitwise_and() {
        let mut bytecode = vec![
            Instruction::Constant(0),
            Instruction::Constant(1),
            Instruction::Call1(12), // &(_)
            Instruction::Return,
        ];
        let mut constants = vec![Value::Number(0xFF.into()), Value::Number(0x0F.into())];
        let mut spans = vec![dummy_span(); bytecode.len()];
        constant_fold(&mut bytecode, &mut constants, &mut spans, &dummy_intern);
        assert_eq!(bytecode.len(), 2);
        if let Instruction::Constant(idx) = bytecode[0] {
            assert_eq!(constants[idx as usize], Value::Number(0x0F.into()));
        } else {
            panic!("Expected Constant");
        }
    }

    #[test]
    fn test_constant_fold_chained() {
        // 1 + 2 + 3 → Constant(1), Constant(2), Call1(+), Constant(3), Call1(+)
        // First fold: 1+2=3, then 3+3=6
        let mut bytecode = vec![
            Instruction::Constant(0),
            Instruction::Constant(1),
            Instruction::Call1(1), // +(_)
            Instruction::Constant(2),
            Instruction::Call1(1), // +(_)
            Instruction::Return,
        ];
        let mut constants = vec![Value::Number(1.0), Value::Number(2.0), Value::Number(3.0)];
        let mut spans = vec![dummy_span(); bytecode.len()];
        constant_fold(&mut bytecode, &mut constants, &mut spans, &dummy_intern);
        // After first fold: Constant(3), Constant(3), Call1(+), Return → folds again to Constant(6), Return
        assert_eq!(bytecode.len(), 2);
        if let Instruction::Constant(idx) = bytecode[0] {
            assert_eq!(constants[idx as usize], Value::Number(6.0));
        } else {
            panic!("Expected Constant");
        }
    }

    #[test]
    fn test_constant_fold_preserves_jump_target() {
        // Constant(a) Constant(b) Call1(+) where Constant(b) is a jump target.
        // The folder must NOT fold because removing a jump target corrupts
        // control flow.
        let mut bytecode = vec![
            Instruction::Constant(0),
            Instruction::Jump(0),     // jumps to index 2
            Instruction::Constant(1), // jump target — must not remove
            Instruction::Call1(1),    // +(_)
            Instruction::Return,
        ];
        let mut constants = vec![Value::Number(1.0), Value::Number(2.0)];
        let mut spans = vec![dummy_span(); bytecode.len()];
        constant_fold(&mut bytecode, &mut constants, &mut spans, &dummy_intern);
        // Should NOT fold — Constant(1) at index 2 is a jump target.
        assert_eq!(bytecode.len(), 5);
    }
}
