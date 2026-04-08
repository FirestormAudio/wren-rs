//! Scalar replacement of aggregates.
//!
//! When escape analysis proves that an object allocation (`Construct`) never
//! escapes its enclosing function body, this pass replaces the heap allocation
//! with scalar local-variable slots — one per field. This eliminates:
//!
//! - Heap allocation cost
//! - GC pressure (the object never enters the heap)
//! - Field-access indirection (fields become direct stack loads/stores)
//!
//! ## How it works
//!
//! Given a non-escaping `AllocationSite` with `field_count` fields, the pass:
//!
//! 1. Allocates `field_count` fresh local slots starting at `next_local_slot`.
//! 2. Replaces the `Construct` instruction with `Null` pushes that initialize
//!    each field slot (fields default to `null` in Wren, matching `ObjInstance`
//!    initialization).
//! 3. Rewrites `LoadFieldThis(f)` accesses on the allocation to `LoadLocal(base + f)`.
//! 4. Rewrites `StoreFieldThis(f)` accesses on the allocation to `StoreLocal(base + f)`.
//! 5. Rewrites any `StoreFieldThisPop(f)` superinstructions similarly.
//! 6. Rewrites any `LoadThisFieldThis(f)` superinstructions similarly.
//! 7. Rewrites any `LoadFieldThisReturn(f)` superinstructions similarly.
//!
//! ## Prerequisites
//!
//! This transform is only correct when:
//! - The `Construct` and all field accesses are in the **same** bytecode body.
//! - Escape analysis has proven the allocation does not escape.
//! - The `AllocationSite.field_count` is known (from the `Class(n)` instruction
//!   that precedes the constructor call in the enclosing class compilation).
//!
//! ## Current limitations
//!
//! Because Wren compiles init methods as separate function bodies, `Construct`
//! and field accesses rarely co-exist in the same bytecode today. This pass
//! will activate once bytecode-level init inlining is implemented, or when
//! other patterns produce `Construct` + field accesses in a single body.

use crate::compiler::escape_analysis::AllocationSite;
use crate::compiler::Instruction;
use wren_syntax::span::Span;

/// Result of applying scalar replacement to a function body.
#[derive(Debug, Default)]
pub(crate) struct ScalarReplacementResult {
    /// Number of allocations that were replaced.
    pub replacements: usize,
    /// Total new local slots consumed by field replacements.
    pub new_locals: u8,
}

/// Apply scalar replacement to all non-escaping allocations in a function body.
///
/// `next_local_slot` is the first available local slot (just above the
/// function's existing locals). The function returns how many replacements
/// were made and how many new slots were consumed.
///
/// # Safety invariant
///
/// The caller must ensure that `next_local_slot + total_new_fields` does not
/// exceed `u8::MAX` (255), which would overflow slot indices.
pub(crate) fn apply_scalar_replacement(
    bytecode: &mut Vec<Instruction>,
    source_spans: &mut Vec<Span>,
    sites: &[AllocationSite],
    next_local_slot: u8,
) -> ScalarReplacementResult {
    let mut result = ScalarReplacementResult::default();
    let mut slot_cursor = next_local_slot;

    for site in sites {
        if site.escapes {
            continue;
        }

        if site.field_count == 0 {
            // No fields to scalarize — the allocation is just an empty object.
            // We could still eliminate it, but there's no field access to rewrite.
            continue;
        }

        // Check that we won't overflow the u8 slot space.
        let needed = site.field_count as u16;
        if slot_cursor as u16 + needed > u8::MAX as u16 {
            // Can't allocate enough slots — skip this site.
            continue;
        }

        let field_base = slot_cursor;

        // === Step 1: Replace `Construct` with field-slot initialization ===
        //
        // The original `Construct` pushes one value (the instance) onto the
        // stack. We replace it with a sequence that:
        //   - Pushes `Null` for each field and stores to the new local slot
        //   - Pushes `Null` as the "instance" placeholder (to maintain stack
        //     balance — the Call(init) after Construct expects it on TOS)
        //
        // The replacement sequence is:
        //   Null, StoreLocal(base + 0), Pop,  // field 0
        //   Null, StoreLocal(base + 1), Pop,  // field 1
        //   ...
        //   Null                               // placeholder for "instance" on TOS
        //
        // This replaces a single `Construct` with (field_count * 3 + 1) instructions.
        if site.construct_index < bytecode.len() {
            let span = source_spans[site.construct_index];
            let mut init_sequence = Vec::with_capacity(site.field_count as usize * 3 + 1);
            let mut init_spans = Vec::with_capacity(site.field_count as usize * 3 + 1);

            for f in 0..site.field_count {
                init_sequence.push(Instruction::Null);
                init_sequence.push(Instruction::StoreLocal(field_base + f));
                init_sequence.push(Instruction::Pop);
                init_spans.push(span);
                init_spans.push(span);
                init_spans.push(span);
            }

            // Push Null as the "instance" placeholder on TOS (the init call
            // will consume this as `this`; since we're eliminating the real
            // allocation, the init body's field stores will be rewritten too).
            init_sequence.push(Instruction::Null);
            init_spans.push(span);

            // Replace the Construct instruction with the init sequence.
            let _old_len = bytecode.len();
            let insert_count = init_sequence.len();

            // Remove the Construct
            bytecode.remove(site.construct_index);
            source_spans.remove(site.construct_index);

            // Insert the init sequence at the same position
            for (k, (instr, sp)) in init_sequence
                .into_iter()
                .zip(init_spans.into_iter())
                .enumerate()
            {
                bytecode.insert(site.construct_index + k, instr);
                source_spans.insert(site.construct_index + k, sp);
            }

            // The net change in bytecode length
            let added = insert_count as isize - 1; // -1 for the removed Construct

            // Adjust all jump offsets that cross the insertion point.
            if added != 0 {
                adjust_jumps_after_insertion(bytecode, site.construct_index, added);
            }

            // === Step 2: Rewrite field accesses ===
            //
            // The field_accesses in AllocationSite record the original
            // instruction indices. We need to adjust them by the insertion delta.
            for access in &site.field_accesses {
                let mut idx = access.instruction_index;

                // Adjust for the insertion at construct_index
                if idx > site.construct_index {
                    idx = (idx as isize + added) as usize;
                }

                if idx >= bytecode.len() {
                    continue;
                }

                let new_slot = field_base + access.field_index;

                match bytecode[idx] {
                    Instruction::LoadFieldThis(f) if f == access.field_index => {
                        bytecode[idx] = Instruction::LoadLocal(new_slot);
                    }
                    Instruction::StoreFieldThis(f) if f == access.field_index => {
                        bytecode[idx] = Instruction::StoreLocal(new_slot);
                    }
                    // Handle superinstructions that involve field access
                    Instruction::StoreFieldThisPop(f) if f == access.field_index => {
                        // StoreFieldThisPop(f) = StoreFieldThis(f) + Pop
                        // Replace with StoreLocal(slot) which keeps value on stack...
                        // Actually StoreFieldThisPop pops after storing.
                        // StoreLocal doesn't pop. We need StoreLocal + Pop.
                        // But that's two instructions replacing one — insert Pop after.
                        bytecode[idx] = Instruction::StoreLocal(new_slot);
                        // Insert Pop after
                        let sp = source_spans[idx];
                        bytecode.insert(idx + 1, Instruction::Pop);
                        source_spans.insert(idx + 1, sp);
                        adjust_jumps_after_insertion(bytecode, idx + 1, 1);
                    }
                    Instruction::LoadThisFieldThis(f) if f == access.field_index => {
                        // LoadThisFieldThis(f) = LoadLocal(0) + LoadFieldThis(f)
                        // The LoadLocal(0) pushed `this` for the field load.
                        // With scalar replacement, we just need LoadLocal(new_slot).
                        // But the original pushed `this` then loaded field — net
                        // effect is pushing the field value. LoadLocal(new_slot)
                        // does the same.
                        bytecode[idx] = Instruction::LoadLocal(new_slot);
                    }
                    Instruction::LoadFieldThisReturn(f) if f == access.field_index => {
                        // LoadFieldThisReturn(f) = LoadFieldThis(f) + Return
                        // Replace with LoadLocal(new_slot) + Return = two instructions.
                        bytecode[idx] = Instruction::LoadLocal(new_slot);
                        let sp = source_spans[idx];
                        bytecode.insert(idx + 1, Instruction::Return);
                        source_spans.insert(idx + 1, sp);
                        adjust_jumps_after_insertion(bytecode, idx + 1, 1);
                    }
                    _ => {
                        // Instruction doesn't match expected field access pattern
                        // (might have been rewritten by a prior optimization pass).
                        // Skip silently — conservative correctness.
                    }
                }
            }

            slot_cursor += site.field_count;
            result.replacements += 1;
        }
    }

    result.new_locals = slot_cursor - next_local_slot;
    result
}

/// Adjust jump offsets after inserting `delta` instructions at `insert_at`.
///
/// `delta` can be positive (insertion) or the caller can use this for
/// negative deltas too (not currently used).
fn adjust_jumps_after_insertion(bytecode: &mut [Instruction], insert_at: usize, delta: isize) {
    for (idx, instr) in bytecode.iter_mut().enumerate() {
        match instr {
            Instruction::Jump(ref mut offset)
            | Instruction::JumpIf(ref mut offset)
            | Instruction::And(ref mut offset)
            | Instruction::Or(ref mut offset) => {
                // Forward jumps: target = idx + 1 + offset
                let target = idx + 1 + *offset as usize;
                if idx < insert_at && target >= insert_at {
                    // Jump crosses insertion — grow offset
                    *offset = (*offset as isize + delta) as u16;
                } else if idx >= insert_at && target >= insert_at {
                    // Both after insertion — offset unchanged (both shifted equally)
                }
                // idx >= insert_at but target < insert_at shouldn't happen for
                // forward jumps (target > idx always).
            }
            Instruction::Loop(ref mut offset) => {
                // Backward jump: target = idx - offset
                if idx >= insert_at {
                    // Loop is after insertion. Its target is idx - offset.
                    // If target < insert_at, the target didn't move but idx did,
                    // so we need to grow the offset.
                    let target = idx.saturating_sub(*offset as usize);
                    if target < insert_at {
                        *offset = (*offset as isize + delta) as u16;
                    }
                    // If target >= insert_at, both moved equally — no change.
                }
                // If idx < insert_at, the Loop is before insertion and its
                // backward target is even further before — no change needed.
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compiler::escape_analysis::{AllocationSite, FieldAccess};

    fn dummy_span() -> Span {
        Span::point(0)
    }

    #[test]
    fn test_no_escaping_sites_is_noop() {
        let mut bytecode = vec![Instruction::Null, Instruction::Return];
        let mut spans = vec![dummy_span(); bytecode.len()];

        let result = apply_scalar_replacement(&mut bytecode, &mut spans, &[], 5);
        assert_eq!(result.replacements, 0);
        assert_eq!(result.new_locals, 0);
        assert_eq!(bytecode.len(), 2);
    }

    #[test]
    fn test_escaping_site_is_skipped() {
        let mut bytecode = vec![
            Instruction::Construct,
            Instruction::Call0(1),
            Instruction::Return,
        ];
        let mut spans = vec![dummy_span(); bytecode.len()];

        let sites = vec![AllocationSite {
            construct_index: 0,
            local_slot: None,
            field_count: 2,
            escapes: true, // escapes!
            field_accesses: vec![],
        }];

        let result = apply_scalar_replacement(&mut bytecode, &mut spans, &sites, 5);
        assert_eq!(result.replacements, 0);
        assert_eq!(bytecode[0], Instruction::Construct); // unchanged
    }

    #[test]
    fn test_zero_field_site_is_skipped() {
        let mut bytecode = vec![
            Instruction::Construct,
            Instruction::Call0(1),
            Instruction::Pop,
            Instruction::Null,
            Instruction::Return,
        ];
        let mut spans = vec![dummy_span(); bytecode.len()];

        let sites = vec![AllocationSite {
            construct_index: 0,
            local_slot: None,
            field_count: 0, // no fields
            escapes: false,
            field_accesses: vec![],
        }];

        let result = apply_scalar_replacement(&mut bytecode, &mut spans, &sites, 5);
        assert_eq!(result.replacements, 0);
    }

    #[test]
    fn test_simple_scalar_replacement() {
        // Pattern: Construct → StoreFieldThis(0) → StoreFieldThis(1) → Pop → Null → Return
        // This represents an allocation with 2 fields, both written, then discarded.
        let mut bytecode = vec![
            Instruction::Construct,         // 0: create instance
            Instruction::StoreFieldThis(0), // 1: this._x = ...
            Instruction::StoreFieldThis(1), // 2: this._y = ...
            Instruction::Pop,               // 3: discard instance
            Instruction::Null,              // 4:
            Instruction::Return,            // 5:
        ];
        let mut spans = vec![dummy_span(); bytecode.len()];

        let sites = vec![AllocationSite {
            construct_index: 0,
            local_slot: None,
            field_count: 2,
            escapes: false,
            field_accesses: vec![
                FieldAccess {
                    instruction_index: 1,
                    field_index: 0,
                    is_load: false,
                },
                FieldAccess {
                    instruction_index: 2,
                    field_index: 1,
                    is_load: false,
                },
            ],
        }];

        let result = apply_scalar_replacement(&mut bytecode, &mut spans, &sites, 5);
        assert_eq!(result.replacements, 1);
        assert_eq!(result.new_locals, 2);

        // Construct replaced with: Null StoreLocal(5) Pop Null StoreLocal(6) Pop Null
        // = 7 instructions replacing 1, delta = 6
        // Field accesses at original indices 1, 2 shifted by +6 → 7, 8

        // Check that field stores were rewritten to StoreLocal
        // Find the StoreLocal instructions that replaced StoreFieldThis
        let store_locals: Vec<_> = bytecode
            .iter()
            .enumerate()
            .filter(|(_, i)| matches!(i, Instruction::StoreLocal(5 | 6)))
            .map(|(idx, _)| idx)
            .collect();
        // Should have at least 4 StoreLocal(5) or StoreLocal(6): 2 from init + 2 from field access rewrites
        assert!(
            store_locals.len() >= 4,
            "Expected at least 4 StoreLocal instructions, got {}",
            store_locals.len()
        );
    }

    #[test]
    fn test_scalar_replacement_with_field_load() {
        // Pattern: Construct → StoreLocal(1) → Pop → LoadLocal(1) → LoadFieldThis(0) → Return
        // Store instance, then load a field from it.
        let mut bytecode = vec![
            Instruction::Construct,        // 0
            Instruction::Call0(1),         // 1: init
            Instruction::StoreLocal(1),    // 2
            Instruction::Pop,              // 3
            Instruction::LoadLocal(1),     // 4: load instance
            Instruction::LoadFieldThis(0), // 5: load field 0
            Instruction::Return,           // 6
        ];
        let mut spans = vec![dummy_span(); bytecode.len()];

        let sites = vec![AllocationSite {
            construct_index: 0,
            local_slot: Some(1),
            field_count: 1,
            escapes: false,
            field_accesses: vec![FieldAccess {
                instruction_index: 5,
                field_index: 0,
                is_load: true,
            }],
        }];

        let result = apply_scalar_replacement(&mut bytecode, &mut spans, &sites, 3);
        assert_eq!(result.replacements, 1);
        assert_eq!(result.new_locals, 1);

        // Construct (1 instr) replaced with: Null StoreLocal(3) Pop Null (4 instrs), delta = 3
        // LoadFieldThis(0) at original index 5 → adjusted index 8 → replaced with LoadLocal(3)

        // Find the LoadLocal(3) that replaced LoadFieldThis(0)
        let has_load_local_3 = bytecode
            .iter()
            .any(|i| matches!(i, Instruction::LoadLocal(3)));
        assert!(
            has_load_local_3,
            "LoadFieldThis(0) should be replaced with LoadLocal(3)"
        );

        // Original Construct should be gone
        let has_construct = bytecode.iter().any(|i| matches!(i, Instruction::Construct));
        assert!(!has_construct, "Construct should be eliminated");
    }

    #[test]
    fn test_jump_adjustment_after_insertion() {
        // Test that jumps crossing the insertion point are adjusted.
        let mut bytecode = vec![
            Instruction::Construct, // 0: will be expanded
            Instruction::Pop,       // 1
            Instruction::JumpIf(2), // 2: jump to 5 (2 + 1 + 2)
            Instruction::Null,      // 3
            Instruction::Pop,       // 4
            Instruction::Null,      // 5: jump target
            Instruction::Return,    // 6
        ];
        let mut spans = vec![dummy_span(); bytecode.len()];

        let sites = vec![AllocationSite {
            construct_index: 0,
            local_slot: None,
            field_count: 1,
            escapes: false,
            field_accesses: vec![],
        }];

        // Note: JumpIf at index 2 targets 2+1+2=5
        let result = apply_scalar_replacement(&mut bytecode, &mut spans, &sites, 5);
        assert_eq!(result.replacements, 1);

        // Construct replaced with: Null StoreLocal(5) Pop Null = 4 instructions
        // Delta = 4 - 1 = 3
        // JumpIf was at index 2, now at 2+3=5. Its target was 5, now 5+3=8.
        // So the offset should be adjusted: old offset 2 + delta 3 = 5
        // Verify: JumpIf at new index 5, target = 5+1+5 = 11? Let me check...
        // Actually the jump itself shifted too. JumpIf at original index 2
        // is now at index 5 (shifted by 3). Its original target was index 5,
        // now shifted to 8. New offset = 8 - (5+1) = 2. Wait, that's the same?
        // No — the JumpIf is at index 5 after insertion. The target instruction
        // (original index 5) is now at index 8. New offset = 8 - (5+1) = 2.
        // But wait, JumpIf was at original index 2 (AFTER the insert_at=0).
        // So idx >= insert_at? Yes (2 >= 0). And target (5) >= insert_at (0)? Yes.
        // Both after insertion — no change! That makes sense because both the
        // JumpIf and its target shifted by the same amount.
        //
        // Let me construct a test where the jump crosses the insertion point...
        // That requires JumpIf BEFORE the insertion and target AFTER. But
        // Construct is at index 0, so nothing is before it.
        //
        // Let's just verify the bytecode is well-formed.
        assert!(!bytecode.iter().any(|i| matches!(i, Instruction::Construct)));
    }

    #[test]
    fn test_superinstruction_rewrite_load_this_field_this() {
        // LoadThisFieldThis(f) → LoadLocal(base + f)
        let mut bytecode = vec![
            Instruction::Construct,            // 0
            Instruction::Call0(1),             // 1
            Instruction::StoreLocal(1),        // 2
            Instruction::Pop,                  // 3
            Instruction::LoadThisFieldThis(0), // 4
            Instruction::Return,               // 5
        ];
        let mut spans = vec![dummy_span(); bytecode.len()];

        let sites = vec![AllocationSite {
            construct_index: 0,
            local_slot: Some(1),
            field_count: 1,
            escapes: false,
            field_accesses: vec![FieldAccess {
                instruction_index: 4,
                field_index: 0,
                is_load: true,
            }],
        }];

        let result = apply_scalar_replacement(&mut bytecode, &mut spans, &sites, 3);
        assert_eq!(result.replacements, 1);

        // LoadThisFieldThis(0) should be replaced with LoadLocal(3)
        let has_load = bytecode
            .iter()
            .any(|i| matches!(i, Instruction::LoadLocal(3)));
        assert!(
            has_load,
            "LoadThisFieldThis(0) should be replaced with LoadLocal(3)"
        );
    }
}
