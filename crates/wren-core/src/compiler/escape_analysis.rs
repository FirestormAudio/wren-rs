//! Escape analysis for stack allocation of short-lived objects
//!
//! This module implements a bytecode-level escape analysis pass that identifies
//! object allocations (`Construct` instruction) whose resulting instances never
//! "escape" their enclosing method. Non-escaping instances can be replaced with
//! scalar local variables (one per field), eliminating heap allocation and GC
//! pressure entirely.
//!
//! ## What "escaping" means
//!
//! An allocation escapes if the resulting value could be observed outside the
//! method that created it. Specifically, a value escapes if it is:
//!
//! 1. **Returned** — `Return` with the value on TOS
//! 2. **Stored in a module variable** — `StoreModuleVar`
//! 3. **Stored in another object's field** — `StoreField`/`StoreFieldThis`
//!    (when the target instance is not the allocation being analyzed)
//! 4. **Passed as an argument** to a non-inlined call — `Call0..Call16`
//! 5. **Captured by an upvalue** — `CloseUpvalue`
//!
//! ## Scalar replacement
//!
//! When an allocation is proven non-escaping, we replace:
//! - `Construct` → eliminated (replaced with `Null` placeholders for field locals)
//! - `LoadFieldThis(f)` on the allocation → `LoadLocal(field_slot + f)`
//! - `StoreFieldThis(f)` on the allocation → `StoreLocal(field_slot + f)`
//!
//! The "field slots" are new local variable slots allocated just above the
//! method's existing locals.
//!
//! ## Limitations
//!
//! This is a conservative, single-pass analysis:
//! - Only analyzes simple constructor patterns within a single method body
//! - Does not perform inter-procedural analysis
//! - Does not handle allocations inside loops (conservative: assumes escape)
//! - Does not handle allocations stored in upvalues
//!
//! Despite these limitations, this catches the most common pattern in Wren:
//! creating a temporary object, calling a few methods on it, and discarding it.

use super::Instruction;
use std::collections::BTreeSet;

/// Result of escape analysis on a single allocation site.
#[derive(Debug, Clone)]
pub(crate) struct AllocationSite {
    /// Index of the `Construct` instruction in the bytecode.
    pub construct_index: usize,
    /// The local slot where the constructed instance is stored (if any).
    /// If `None`, the instance is used ephemerally on the stack.
    pub local_slot: Option<u8>,
    /// Number of fields the instance has (from the `Class(n)` instruction).
    pub field_count: u8,
    /// Whether the allocation escapes.
    pub escapes: bool,
    /// Indices of `LoadFieldThis`/`StoreFieldThis` instructions that access
    /// this allocation (only meaningful if `escapes == false`).
    pub field_accesses: Vec<FieldAccess>,
}

/// A field access on a tracked allocation.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub(crate) struct FieldAccess {
    /// Bytecode index of the field access instruction.
    pub instruction_index: usize,
    /// Field index.
    pub field_index: u8,
    /// Whether this is a load or store.
    pub is_load: bool,
}

/// Analyze bytecode for non-escaping allocations.
///
/// Scans the bytecode for `Construct` instructions and tracks the resulting
/// value through the instruction stream. Returns a list of allocation sites
/// with their escape status.
///
/// This analysis is designed to run on **method bodies** (not module-level code),
/// where allocations typically follow a `Construct` → `Call(init)` → use pattern.
pub(crate) fn analyze_escapes(bytecode: &[Instruction]) -> Vec<AllocationSite> {
    let mut sites = Vec::new();
    let jump_targets = collect_jump_targets(bytecode);

    let mut i = 0;
    while i < bytecode.len() {
        if let Instruction::Construct = bytecode[i] {
            let site = analyze_single_allocation(bytecode, i, &jump_targets);
            sites.push(site);
        }
        i += 1;
    }

    sites
}

/// Analyze a single `Construct` allocation site.
fn analyze_single_allocation(
    bytecode: &[Instruction],
    construct_index: usize,
    jump_targets: &BTreeSet<usize>,
) -> AllocationSite {
    // After Construct, the instance is on TOS. Track where it goes.
    // The typical pattern is:
    //   Construct               -- instance on TOS
    //   Call1(init_symbol)      -- calls init, returns instance
    //   StoreLocal(slot)        -- stores to local (or stays on stack)
    //   ... use via LoadLocal(slot) + LoadFieldThis/StoreFieldThis ...
    //   ... or Pop / Return ...

    let mut site = AllocationSite {
        construct_index,
        local_slot: None,
        field_count: 0,
        escapes: false,
        field_accesses: Vec::new(),
    };

    // Conservative: if the Construct is inside a loop (jump target before it
    // points to or past it), mark as escaping. The allocation could be
    // repeated, and tracking becomes complex.
    for &target in jump_targets {
        if target <= construct_index {
            // A backward jump target before the construct means we might
            // be inside a loop body.
            // Check if any Loop instruction after construct_index jumps back
            // to before construct_index.
            for (j, instr) in bytecode.iter().enumerate().skip(construct_index + 1) {
                if let Instruction::Loop(offset) = instr {
                    let loop_target = j.saturating_sub(*offset as usize);
                    if loop_target <= construct_index {
                        site.escapes = true;
                        return site;
                    }
                }
            }
        }
    }

    // Track the allocated value. After Construct, TOS is the instance.
    // We need to trace what happens to this value.
    //
    // Strategy: walk instructions after Construct and track the "stack depth
    // offset" of our value relative to the current TOS. If the value is
    // stored to a local, we switch to tracking the local slot.

    let mut stack_offset: Option<i32> = Some(0); // 0 = TOS, 1 = below TOS, etc.
    let mut tracked_local: Option<u8> = None;

    let mut j = construct_index + 1;
    while j < bytecode.len() {
        // If this instruction is a jump target, we can't be sure about
        // the stack state — conservatively mark as escaping.
        if jump_targets.contains(&j) && stack_offset.is_some() {
            // Another path could reach here with different stack state
            site.escapes = true;
            return site;
        }

        match bytecode[j] {
            // === Instructions that consume TOS or push onto stack ===
            Instruction::StoreLocal(slot) => {
                if let Some(0) = stack_offset {
                    // Our value is being stored to a local
                    tracked_local = Some(slot);
                    site.local_slot = Some(slot);
                    stack_offset = None; // No longer on the stack
                } else if let Some(ref mut off) = stack_offset {
                    // StoreLocal pops TOS
                    *off -= 1;
                    if *off < 0 {
                        stack_offset = None;
                    }
                }
            }

            Instruction::Pop => {
                if let Some(0) = stack_offset {
                    // Our value is being discarded — it doesn't escape!
                    stack_offset = None;
                } else if let Some(ref mut off) = stack_offset {
                    *off -= 1;
                    if *off < 0 {
                        stack_offset = None;
                    }
                }
            }

            Instruction::Return | Instruction::NullReturn => {
                if let Some(0) = stack_offset {
                    // Value is being returned — it escapes!
                    site.escapes = true;
                    return site;
                }
                if let Some(slot) = tracked_local {
                    // Check if Return returns LoadLocal(slot)
                    if j > 0 {
                        if let Instruction::LoadLocal(s) = bytecode[j - 1] {
                            if s == slot {
                                site.escapes = true;
                                return site;
                            }
                        }
                    }
                }
                break; // End of method
            }

            Instruction::LoadFieldThisReturn(_f) => {
                // This is a fused getter — if our tracked allocation is in slot 0
                // (this), the field value returns, not the allocation itself.
                // But if our allocation is in the receiver position, its field
                // is returned, not the allocation — that's fine.
                if stack_offset.is_some() {
                    // If our value is still on the stack at all, this is complex.
                    site.escapes = true;
                    return site;
                }
                break;
            }

            // === Call instructions — the value escapes if passed as arg ===
            Instruction::Call0(_sym)
            | Instruction::Call1(_sym)
            | Instruction::Call2(_sym)
            | Instruction::Call3(_sym)
            | Instruction::Call4(_sym)
            | Instruction::Call5(_sym)
            | Instruction::Call6(_sym)
            | Instruction::Call7(_sym)
            | Instruction::Call8(_sym)
            | Instruction::Call9(_sym)
            | Instruction::Call10(_sym)
            | Instruction::Call11(_sym)
            | Instruction::Call12(_sym)
            | Instruction::Call13(_sym)
            | Instruction::Call14(_sym)
            | Instruction::Call15(_sym)
            | Instruction::Call16(_sym) => {
                let arg_count = call_arg_count(&bytecode[j]);

                if let Some(off) = stack_offset {
                    // Our value is on the stack. Check if it's consumed by this call.
                    // A CallN pops receiver + N args (total N+1 values) and pushes 1 result.
                    // If our value is within the consumed range, it's passed to the callee.
                    if off >= 0 && off <= arg_count as i32 {
                        // Special case: if it's the receiver (offset == arg_count)
                        // and this is the init call immediately after Construct,
                        // that's expected — init returns `this`.
                        if j == construct_index + 1 {
                            // This is the init call. The Construct pattern is:
                            // Construct → Call(init) → the result is still our instance
                            // After the call, TOS is the init return value (which is `this`)
                            stack_offset = Some(0);
                        } else {
                            // Passed to an arbitrary method — escapes
                            site.escapes = true;
                            return site;
                        }
                    } else {
                        // Our value isn't consumed by this call. Adjust offset:
                        // CallN pops N+1, pushes 1, net change = -N
                        if let Some(ref mut off) = stack_offset {
                            *off -= arg_count as i32;
                            if *off < 0 {
                                stack_offset = None;
                            }
                        }
                    }
                } else if let Some(slot) = tracked_local {
                    // Check if our tracked local is loaded onto the stack as an argument
                    // in the instructions leading up to this call.
                    let range_start = j.saturating_sub(arg_count + 1);
                    for instr in bytecode.iter().take(j).skip(range_start) {
                        if let Instruction::LoadLocal(s) = instr {
                            if *s == slot {
                                site.escapes = true;
                                return site;
                            }
                        }
                    }
                }
            }

            // === Store to module variable — escapes ===
            Instruction::StoreModuleVar(_) => {
                if let Some(0) = stack_offset {
                    site.escapes = true;
                    return site;
                }
            }

            // === Store to another object's field — escapes ===
            Instruction::StoreField(_) => {
                if let Some(off) = stack_offset {
                    if off <= 1 {
                        site.escapes = true;
                        return site;
                    }
                }
            }

            Instruction::StoreFieldThis(f) => {
                // If our value is the one being stored (TOS), track the field access
                if let Some(0) = stack_offset {
                    // This stores our allocation into a field of `this` —
                    // unless `this` IS our allocation.
                    if tracked_local == Some(0) || (construct_index + 1 == j) {
                        // Storing into self — that's a field write, track it
                        site.field_accesses.push(FieldAccess {
                            instruction_index: j,
                            field_index: f,
                            is_load: false,
                        });
                    } else {
                        site.escapes = true;
                        return site;
                    }
                }
            }

            // === Close upvalue — escapes if our value is captured ===
            Instruction::CloseUpvalue => {
                // Conservative: if we're tracking a local and it could be captured
                if tracked_local.is_some() {
                    site.escapes = true;
                    return site;
                }
            }

            // === Load field from our tracked allocation ===
            Instruction::LoadFieldThis(f) => {
                if let Some(0) = stack_offset {
                    // Loading a field from our allocation (on TOS as `this`)
                    site.field_accesses.push(FieldAccess {
                        instruction_index: j,
                        field_index: f,
                        is_load: true,
                    });
                }
            }

            // === Push instructions increase stack offset ===
            Instruction::LoadLocal(s) => {
                if let Some(ref mut off) = stack_offset {
                    *off += 1;
                }
                // Check if loading our tracked local
                if let Some(slot) = tracked_local {
                    if s == slot {
                        // Our allocation is back on the stack
                        // Don't update stack_offset tracking — too complex
                    }
                }
            }
            Instruction::LoadUpvalue(_)
            | Instruction::LoadModuleVar(_)
            | Instruction::LoadField(_)
            | Instruction::Constant(_)
            | Instruction::Null
            | Instruction::True
            | Instruction::False
            | Instruction::Dup => {
                if let Some(ref mut off) = stack_offset {
                    *off += 1;
                }
            }

            // === Jump instructions — conservative ===
            Instruction::Jump(_)
            | Instruction::JumpIf(_)
            | Instruction::And(_)
            | Instruction::Or(_)
            | Instruction::Loop(_) => {
                if stack_offset.is_some() || tracked_local.is_some() {
                    // Control flow with our allocation live — conservatively escape
                    site.escapes = true;
                    return site;
                }
            }

            // === Closure capture — escapes ===
            Instruction::Closure(_) => {
                if tracked_local.is_some() {
                    // A closure is being created — it could capture our local
                    site.escapes = true;
                    return site;
                }
            }

            // All other instructions: don't affect our tracking
            _ => {}
        }

        j += 1;
    }

    site
}

/// Get the argument count from a Call instruction variant.
fn call_arg_count(instr: &Instruction) -> usize {
    match instr {
        Instruction::Call0(_) => 0,
        Instruction::Call1(_) => 1,
        Instruction::Call2(_) => 2,
        Instruction::Call3(_) => 3,
        Instruction::Call4(_) => 4,
        Instruction::Call5(_) => 5,
        Instruction::Call6(_) => 6,
        Instruction::Call7(_) => 7,
        Instruction::Call8(_) => 8,
        Instruction::Call9(_) => 9,
        Instruction::Call10(_) => 10,
        Instruction::Call11(_) => 11,
        Instruction::Call12(_) => 12,
        Instruction::Call13(_) => 13,
        Instruction::Call14(_) => 14,
        Instruction::Call15(_) => 15,
        Instruction::Call16(_) => 16,
        _ => 0,
    }
}

/// Collect all jump targets in the bytecode.
fn collect_jump_targets(bytecode: &[Instruction]) -> BTreeSet<usize> {
    let mut targets = BTreeSet::new();
    for (i, instr) in bytecode.iter().enumerate() {
        match instr {
            Instruction::Jump(offset)
            | Instruction::JumpIf(offset)
            | Instruction::And(offset)
            | Instruction::Or(offset) => {
                targets.insert(i + 1 + *offset as usize);
            }
            Instruction::Loop(offset) => {
                targets.insert(i.saturating_sub(*offset as usize));
            }
            _ => {}
        }
    }
    targets
}

/// Summary statistics from escape analysis on a set of method bodies.
#[derive(Debug, Default)]
#[allow(dead_code)]
pub(crate) struct EscapeAnalysisStats {
    /// Total allocations analyzed.
    pub total_allocations: usize,
    /// Allocations proven non-escaping (candidates for scalar replacement).
    pub non_escaping: usize,
    /// Allocations that escape.
    pub escaping: usize,
}

impl EscapeAnalysisStats {
    #[allow(dead_code)]
    pub fn from_sites(sites: &[AllocationSite]) -> Self {
        let total = sites.len();
        let non_escaping = sites.iter().filter(|s| !s.escapes).count();
        Self {
            total_allocations: total,
            non_escaping,
            escaping: total - non_escaping,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compiler::Instruction;

    #[test]
    fn test_simple_construct_no_escape() {
        // Pattern: Construct → Call0(init) → Pop
        // The constructed instance is created, initialized, and discarded.
        let bytecode = vec![
            Instruction::Construct,
            Instruction::Call0(1), // init
            Instruction::Pop,
            Instruction::Null,
            Instruction::Return,
        ];

        let sites = analyze_escapes(&bytecode);
        assert_eq!(sites.len(), 1);
        assert!(
            !sites[0].escapes,
            "Instance should not escape — it's popped"
        );
    }

    #[test]
    fn test_construct_returned_escapes() {
        // Pattern: Construct → Call0(init) → Return
        // The constructed instance is returned — it escapes.
        let bytecode = vec![
            Instruction::Construct,
            Instruction::Call0(1), // init
            Instruction::Return,
        ];

        let sites = analyze_escapes(&bytecode);
        assert_eq!(sites.len(), 1);
        assert!(sites[0].escapes, "Returned instance should escape");
    }

    #[test]
    fn test_construct_stored_module_var_escapes() {
        // Pattern: Construct → Call0(init) → StoreModuleVar
        let bytecode = vec![
            Instruction::Construct,
            Instruction::Call0(1),
            Instruction::StoreModuleVar(0),
            Instruction::Null,
            Instruction::Return,
        ];

        let sites = analyze_escapes(&bytecode);
        assert_eq!(sites.len(), 1);
        assert!(
            sites[0].escapes,
            "Instance stored in module var should escape"
        );
    }

    #[test]
    fn test_construct_in_loop_escapes() {
        // Pattern: Loop body containing Construct
        let bytecode = vec![
            Instruction::Null,      // 0: loop condition setup
            Instruction::JumpIf(4), // 1: jump to 6 if false
            Instruction::Construct, // 2: allocation inside loop
            Instruction::Call0(1),  // 3: init
            Instruction::Pop,       // 4: discard
            Instruction::Loop(5),   // 5: jump back to 0
            Instruction::Null,      // 6: after loop
            Instruction::Return,    // 7:
        ];

        let sites = analyze_escapes(&bytecode);
        assert_eq!(sites.len(), 1);
        assert!(
            sites[0].escapes,
            "Allocation inside loop should conservatively escape"
        );
    }

    #[test]
    fn test_no_constructs() {
        let bytecode = vec![Instruction::Null, Instruction::Return];

        let sites = analyze_escapes(&bytecode);
        assert!(sites.is_empty());
    }

    #[test]
    fn test_construct_passed_to_call_escapes() {
        // Pattern: Construct → Call0(init) → StoreLocal(1) → LoadLocal(1) → Call1(method)
        // The instance is passed as an argument — it escapes.
        let bytecode = vec![
            Instruction::Construct,
            Instruction::Call0(1), // init
            Instruction::StoreLocal(1),
            Instruction::LoadLocal(2), // some other receiver
            Instruction::LoadLocal(1), // our instance as arg
            Instruction::Call1(5),     // some method(instance)
            Instruction::Pop,
            Instruction::Null,
            Instruction::Return,
        ];

        let sites = analyze_escapes(&bytecode);
        assert_eq!(sites.len(), 1);
        assert!(sites[0].escapes, "Instance passed as arg should escape");
    }

    #[test]
    fn test_stats() {
        let sites = vec![
            AllocationSite {
                construct_index: 0,
                local_slot: None,
                field_count: 0,
                escapes: false,
                field_accesses: vec![],
            },
            AllocationSite {
                construct_index: 5,
                local_slot: None,
                field_count: 0,
                escapes: true,
                field_accesses: vec![],
            },
        ];

        let stats = EscapeAnalysisStats::from_sites(&sites);
        assert_eq!(stats.total_allocations, 2);
        assert_eq!(stats.non_escaping, 1);
        assert_eq!(stats.escaping, 1);
    }
}
