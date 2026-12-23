//! Evaluates expressions that are entered in the debugger. They can read values
//! but not call methods, since the VM is in the middle of running the program.

use std::os::raw::c_int;

use super::super::ffi::{self, ObjFiber, WrenVM};
use super::hook::DebugHook;
use super::info::{class_fields, DEBUG_INFO};
use super::inspect::{cstr, value_ref};
use super::session::EvalOutcome;

/// An evaluated value: either a live VM value handle, or a computed primitive.
/// Handles are opaque u64s valid only while the VM is parked at a breakpoint.
pub(super) enum EvalValue {
    Handle(u64),
    Num(f64),
    Bool(bool),
    Str(String),
    Null,
}

/// Parse an expression entered in the debugger.
pub(super) fn parse_expression(source: &str) -> Result<wren_syntax::ast::Expr, String> {
    wren_syntax::parser::parse_expression(source).map_err(|errors| errors[0].message.clone())
}

/// A primitive value extracted from a Wren value handle (or directly computed).
pub(super) enum Prim {
    Num(f64),
    Bool(bool),
    Str(String),
    Null,
}

/// Extract a primitive from any `EvalValue`. For `Handle` variants the value
/// is inspected via the C shims; non-primitive handles return an error.
/// This must only be called while the VM is parked (handles are valid).
pub(super) fn to_prim(value: EvalValue) -> Result<Prim, String> {
    match value {
        EvalValue::Num(n) => Ok(Prim::Num(n)),
        EvalValue::Bool(b) => Ok(Prim::Bool(b)),
        EvalValue::Str(s) => Ok(Prim::Str(s)),
        EvalValue::Null => Ok(Prim::Null),
        EvalValue::Handle(h) => unsafe {
            if ffi::shimDebugValueIsNull(h) != 0 {
                Ok(Prim::Null)
            } else if ffi::shimDebugValueIsNum(h) != 0 {
                Ok(Prim::Num(ffi::shimDebugValueAsNum(h)))
            } else if ffi::shimDebugValueIsBool(h) != 0 {
                Ok(Prim::Bool(ffi::shimDebugValueAsBool(h) != 0))
            } else if ffi::shimDebugValueIsString(h) != 0 {
                Ok(Prim::Str(cstr(ffi::shimDebugValueAsCStr(h))))
            } else {
                Err("operand is not a primitive value".to_string())
            }
        },
    }
}

/// Wren truthiness: only `false` and `null` are falsey.
pub(super) fn truthy(p: &Prim) -> bool {
    !matches!(p, Prim::Bool(false) | Prim::Null)
}

/// Convert a `Prim` back to an `EvalValue`.
pub(super) fn prim_to_eval(p: Prim) -> EvalValue {
    match p {
        Prim::Num(n) => EvalValue::Num(n),
        Prim::Bool(b) => EvalValue::Bool(b),
        Prim::Str(s) => EvalValue::Str(s),
        Prim::Null => EvalValue::Null,
    }
}

/// Evaluate a binary operation on two primitive operands.
pub(super) fn eval_binary(
    op: wren_syntax::ast::BinaryOp,
    l: Prim,
    r: Prim,
) -> Result<EvalValue, String> {
    use wren_syntax::ast::BinaryOp as B;
    match op {
        // Arithmetic — numbers only; Add also concatenates two strings.
        B::Add => match (l, r) {
            (Prim::Num(a), Prim::Num(b)) => Ok(EvalValue::Num(a + b)),
            (Prim::Str(a), Prim::Str(b)) => Ok(EvalValue::Str(a + &b)),
            _ => Err("'+' requires two numbers or two strings".to_string()),
        },
        B::Subtract => match (l, r) {
            (Prim::Num(a), Prim::Num(b)) => Ok(EvalValue::Num(a - b)),
            _ => Err("'-' requires two numbers".to_string()),
        },
        B::Multiply => match (l, r) {
            (Prim::Num(a), Prim::Num(b)) => Ok(EvalValue::Num(a * b)),
            _ => Err("'*' requires two numbers".to_string()),
        },
        B::Divide => match (l, r) {
            (Prim::Num(a), Prim::Num(b)) => Ok(EvalValue::Num(a / b)),
            _ => Err("'/' requires two numbers".to_string()),
        },
        B::Modulo => match (l, r) {
            (Prim::Num(a), Prim::Num(b)) => Ok(EvalValue::Num(a % b)),
            _ => Err("'%' requires two numbers".to_string()),
        },
        // Equality — cross-type is always not-equal.
        B::Equal => Ok(EvalValue::Bool(match (l, r) {
            (Prim::Num(a), Prim::Num(b)) => a == b,
            (Prim::Bool(a), Prim::Bool(b)) => a == b,
            (Prim::Str(a), Prim::Str(b)) => a == b,
            (Prim::Null, Prim::Null) => true,
            _ => false,
        })),
        B::NotEqual => Ok(EvalValue::Bool(match (l, r) {
            (Prim::Num(a), Prim::Num(b)) => a != b,
            (Prim::Bool(a), Prim::Bool(b)) => a != b,
            (Prim::Str(a), Prim::Str(b)) => a != b,
            (Prim::Null, Prim::Null) => false,
            _ => true,
        })),
        // Ordered comparisons — numbers and strings only.
        B::LessThan => match (l, r) {
            (Prim::Num(a), Prim::Num(b)) => Ok(EvalValue::Bool(a < b)),
            (Prim::Str(a), Prim::Str(b)) => Ok(EvalValue::Bool(a < b)),
            _ => Err("'<' requires two numbers or two strings".to_string()),
        },
        B::LessEqual => match (l, r) {
            (Prim::Num(a), Prim::Num(b)) => Ok(EvalValue::Bool(a <= b)),
            (Prim::Str(a), Prim::Str(b)) => Ok(EvalValue::Bool(a <= b)),
            _ => Err("'<=' requires two numbers or two strings".to_string()),
        },
        B::GreaterThan => match (l, r) {
            (Prim::Num(a), Prim::Num(b)) => Ok(EvalValue::Bool(a > b)),
            (Prim::Str(a), Prim::Str(b)) => Ok(EvalValue::Bool(a > b)),
            _ => Err("'>' requires two numbers or two strings".to_string()),
        },
        B::GreaterEqual => match (l, r) {
            (Prim::Num(a), Prim::Num(b)) => Ok(EvalValue::Bool(a >= b)),
            (Prim::Str(a), Prim::Str(b)) => Ok(EvalValue::Bool(a >= b)),
            _ => Err("'>=' requires two numbers or two strings".to_string()),
        },
        // Unsupported operators.
        B::BitwiseAnd
        | B::BitwiseOr
        | B::BitwiseXor
        | B::LeftShift
        | B::RightShift
        | B::Range
        | B::RangeInclusive => Err("operator not supported".to_string()),
    }
}

/// Parse `expr`, walk the AST path nodes (no operators), then render.
/// Two-phase: `eval_node` is pure (no hook), `render_eval` mutates hook.
pub(super) fn eval_expression(
    vm: *mut WrenVM,
    fiber: *mut ObjFiber,
    hook: &mut DebugHook,
    frame_index: i32,
    expr: &str,
) -> Result<EvalOutcome, String> {
    let ast = parse_expression(expr)?;
    let value = eval_node(vm, fiber, frame_index, &ast)?;
    Ok(render_eval(vm, hook, value))
}

/// Walk an expression AST node and return an `EvalValue`.
/// Must NOT touch `hook` — all reads go through shims or thread-local tables.
pub(super) fn eval_node(
    vm: *mut WrenVM,
    fiber: *mut ObjFiber,
    frame_index: i32,
    node: &wren_syntax::ast::Expr,
) -> Result<EvalValue, String> {
    use wren_syntax::ast::{ExprKind as K, UnaryOp};
    match &node.kind {
        K::Number(n) => Ok(EvalValue::Num(*n)),
        K::Bool(b) => Ok(EvalValue::Bool(*b)),
        K::Null => Ok(EvalValue::Null),
        K::String(bytes) => Ok(EvalValue::Str(String::from_utf8_lossy(bytes).into_owned())),
        K::Grouping(inner) => eval_node(vm, fiber, frame_index, inner),
        K::Variable(name) => resolve_variable(vm, fiber, frame_index, name)
            .map(EvalValue::Handle)
            .ok_or_else(|| format!("unknown variable '{name}'")),
        K::This => receiver_handle(fiber, frame_index)
            .map(EvalValue::Handle)
            .ok_or_else(|| "no receiver in this frame".to_string()),
        K::Field(name) => {
            let recv = receiver_handle(fiber, frame_index)
                .ok_or_else(|| "no receiver in this frame".to_string())?;
            find_field(vm, recv, name)
                .map(EvalValue::Handle)
                .ok_or_else(|| format!("no field '{name}'"))
        }
        K::DotCall {
            receiver,
            method,
            args: None,
            block_arg: None,
            ..
        } => {
            let recv = expect_handle(eval_node(vm, fiber, frame_index, receiver)?)?;
            // Property access: look up the instance field `_<method>`.
            let field = format!("_{method}");
            find_field(vm, recv, &field)
                .map(EvalValue::Handle)
                .ok_or_else(|| format!("no field '{method}'"))
        }
        K::DotCall { .. } => Err("method calls are not supported in evaluate".to_string()),
        K::Subscript { receiver, args } if args.len() == 1 => {
            let recv = expect_handle(eval_node(vm, fiber, frame_index, receiver)?)?;
            let index = eval_node(vm, fiber, frame_index, &args[0])?;
            index_value(vm, recv, index)
        }
        K::Unary { op, operand, .. } => {
            let v = to_prim(eval_node(vm, fiber, frame_index, operand)?)?;
            match op {
                UnaryOp::Negate => match v {
                    Prim::Num(n) => Ok(EvalValue::Num(-n)),
                    _ => Err("'-' expects a number".into()),
                },
                UnaryOp::Not => Ok(EvalValue::Bool(!truthy(&v))),
                UnaryOp::BitwiseNot => Err("'~' is not supported".into()),
            }
        }
        K::LogicalAnd { left, right } => {
            let l = to_prim(eval_node(vm, fiber, frame_index, left)?)?;
            if !truthy(&l) {
                Ok(prim_to_eval(l))
            } else {
                eval_node(vm, fiber, frame_index, right)
            }
        }
        K::LogicalOr { left, right } => {
            let l = to_prim(eval_node(vm, fiber, frame_index, left)?)?;
            if truthy(&l) {
                Ok(prim_to_eval(l))
            } else {
                eval_node(vm, fiber, frame_index, right)
            }
        }
        K::Binary {
            left, op, right, ..
        } => {
            let l = to_prim(eval_node(vm, fiber, frame_index, left)?)?;
            let r = to_prim(eval_node(vm, fiber, frame_index, right)?)?;
            eval_binary(*op, l, r)
        }
        _ => Err("unsupported expression".to_string()),
    }
}

/// Search in-scope locals at `frame_index`, then module variables, for `name`.
/// Returns the VM value handle (u64) on a match, `None` otherwise.
pub(super) fn resolve_variable(
    vm: *mut WrenVM,
    fiber: *mut ObjFiber,
    frame_index: i32,
    name: &str,
) -> Option<u64> {
    let count = unsafe { ffi::shimDebugFrameCount(fiber) };
    if frame_index < 0 || frame_index >= count {
        return None;
    }
    let raw = count - 1 - frame_index;
    let fn_ptr = unsafe { ffi::shimDebugFrameFn(fiber, raw) } as usize;
    let ip = unsafe { ffi::shimDebugFrameIp(fiber, raw) };
    if fn_ptr == 0 || ip < 0 {
        return None;
    }
    let ip = ip as u32;

    // Search locals (in-scope by ip range) first.
    let local_slot: Option<c_int> = DEBUG_INFO.with(|d| {
        let map = d.borrow();
        let locals = map.get(&fn_ptr)?;
        locals
            .iter()
            .find(|l| ip >= l.start && ip < l.end && l.name == name)
            .map(|l| l.slot as c_int)
    });
    if let Some(slot) = local_slot {
        return Some(unsafe { ffi::shimDebugSlotValue(fiber, raw, slot) });
    }

    // Fall back to module variables.
    let n = unsafe { ffi::shimDebugModuleVarCount(fiber, raw) };
    for i in 0..n {
        let var_name = cstr(unsafe { ffi::shimDebugModuleVarName(fiber, raw, i) });
        if var_name == name {
            return Some(unsafe { ffi::shimDebugModuleVarValue(fiber, raw, i) });
        }
    }

    // Also check vm parameter for completeness (not touching hook).
    let _ = vm;
    None
}

/// Return the value handle for slot 0 (the receiver / `this`) of `frame_index`.
pub(super) fn receiver_handle(fiber: *mut ObjFiber, frame_index: i32) -> Option<u64> {
    let count = unsafe { ffi::shimDebugFrameCount(fiber) };
    if frame_index < 0 || frame_index >= count {
        return None;
    }
    let raw = count - 1 - frame_index;
    Some(unsafe { ffi::shimDebugSlotValue(fiber, raw, 0) })
}

/// Look up an instance field by name on `instance_handle`.
///
/// `field_name` may start with `_` or not; it is normalized to the `_`-prefixed
/// form that `class_fields` stores. Applies the `inherited` offset so that
/// inherited fields at low indices are skipped over correctly.
pub(super) fn find_field(vm: *mut WrenVM, instance_handle: u64, field_name: &str) -> Option<u64> {
    // Must be an instance (kind == 3).
    let kind = unsafe { ffi::shimDebugValueKind(vm, instance_handle) };
    if kind != 3 {
        return None;
    }

    // Normalize: ensure the name has the `_` prefix that CLASS_FIELDS uses.
    let normalized;
    let key: &str = if field_name.starts_with('_') {
        field_name
    } else {
        normalized = format!("_{field_name}");
        &normalized
    };

    let class = cstr(unsafe { ffi::shimDebugInstanceClassName(vm, instance_handle) });
    let names = class_fields(&class)?;
    let n = unsafe { ffi::shimDebugInstanceFieldCount(instance_handle) };
    let inherited = (n as usize).saturating_sub(names.len());

    for i in 0..n {
        if (i as usize) < inherited {
            // Inherited slot — not in our name table, skip.
            continue;
        }
        let registered = names.get(i as usize - inherited).map(String::as_str);
        if registered == Some(key) {
            return Some(unsafe { ffi::shimDebugInstanceFieldAt(instance_handle, i) });
        }
    }
    None
}

/// Index into a list or map value, returning the element as an `EvalValue::Handle`.
pub(super) fn index_value(
    vm: *mut WrenVM,
    recv: u64,
    index: EvalValue,
) -> Result<EvalValue, String> {
    let kind = unsafe { ffi::shimDebugValueKind(vm, recv) };
    match kind {
        1 => {
            // List: index must be numeric.
            let idx = match index {
                EvalValue::Num(n) => n as i32,
                _ => return Err("list index must be a number".to_string()),
            };
            let len = unsafe { ffi::shimDebugListLen(recv) };
            if idx < 0 || idx >= len {
                return Err(format!("index {idx} out of bounds (length {len})"));
            }
            Ok(EvalValue::Handle(unsafe {
                ffi::shimDebugListAt(recv, idx)
            }))
        }
        2 => {
            // Map: compare rendered key to the rendered index value.
            let index_rendered = render_index_key(vm, &index);
            let cap = unsafe { ffi::shimDebugMapCapacity(recv) };
            for i in 0..cap {
                if unsafe { ffi::shimDebugMapEntryInUse(recv, i) } != 0 {
                    let k = unsafe { ffi::shimDebugMapEntryKey(recv, i) };
                    let key_s = cstr(unsafe { ffi::shimDebugRenderValue(vm, k) });
                    if key_s == index_rendered {
                        return Ok(EvalValue::Handle(unsafe {
                            ffi::shimDebugMapEntryValue(recv, i)
                        }));
                    }
                }
            }
            Err("key not found in map".to_string())
        }
        _ => Err("subscript requires a list or map".to_string()),
    }
}

/// Render an `EvalValue` as a string suitable for map-key comparison.
pub(super) fn render_index_key(vm: *mut WrenVM, v: &EvalValue) -> String {
    match v {
        EvalValue::Num(n) => format_wren_num(*n),
        EvalValue::Str(s) => format!("\"{s}\""),
        EvalValue::Bool(b) => {
            if *b {
                "true".to_string()
            } else {
                "false".to_string()
            }
        }
        EvalValue::Null => "null".to_string(),
        EvalValue::Handle(h) => cstr(unsafe { ffi::shimDebugRenderValue(vm, *h) }),
    }
}

/// Format a Wren number, approximating `%.14g` (removes trailing zeros, no decimal
/// point for integers in the safe range).
pub(super) fn format_wren_num(n: f64) -> String {
    if n.is_finite() && n.fract() == 0.0 && n.abs() < 1.0e15 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

/// Unwrap a `Handle` from an `EvalValue`, or error if it is a primitive.
pub(super) fn expect_handle(v: EvalValue) -> Result<u64, String> {
    match v {
        EvalValue::Handle(h) => Ok(h),
        _ => Err("expected an object, got a primitive value".to_string()),
    }
}

/// Render an `EvalValue` as a plain string (no hook, no var_ref allocation).
/// Used by logpoint formatting and as the string half of `render_eval`.
pub(super) fn eval_value_to_string(vm: *mut WrenVM, value: &EvalValue) -> String {
    match value {
        EvalValue::Handle(h) => cstr(unsafe { ffi::shimDebugRenderValue(vm, *h) }),
        EvalValue::Num(n) => format_wren_num(*n),
        EvalValue::Bool(b) => {
            if *b {
                "true".to_string()
            } else {
                "false".to_string()
            }
        }
        EvalValue::Str(s) => format!("\"{s}\""),
        EvalValue::Null => "null".to_string(),
    }
}

/// Render an `EvalValue` into an `EvalOutcome`.
/// For handles: renders via `shimDebugRenderValue` and allocates a var_ref if
/// the value is expandable (list/map/instance).
/// For primitives: formats as a string, var_ref = 0.
/// Only this function touches `hook` (borrow discipline).
pub(super) fn render_eval(vm: *mut WrenVM, hook: &mut DebugHook, value: EvalValue) -> EvalOutcome {
    match value {
        EvalValue::Handle(h) => {
            let result = eval_value_to_string(vm, &EvalValue::Handle(h));
            let vr = value_ref(vm, hook, h);
            EvalOutcome {
                result,
                var_ref: vr,
            }
        }
        other => EvalOutcome {
            result: eval_value_to_string(vm, &other),
            var_ref: 0,
        },
    }
}
