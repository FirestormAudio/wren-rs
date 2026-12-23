//! Evaluates expressions that are entered in the debugger. They can read values
//! but not call methods, since the VM is in the middle of running the program.

use super::inspect::Stop;
use super::program::{render_primitive, Program, ValueKind};
use super::session::EvalOutcome;

/// An evaluated value: either one of the program, or a computed primitive.
pub(super) enum EvalValue<V> {
    Handle(V),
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

/// Extract a primitive from any `EvalValue`. Other values return an error.
pub(super) fn to_prim<P: Program>(program: &P, value: EvalValue<P::Value>) -> Result<Prim, String> {
    Ok(match value {
        EvalValue::Num(n) => Prim::Num(n),
        EvalValue::Bool(b) => Prim::Bool(b),
        EvalValue::Str(s) => Prim::Str(s),
        EvalValue::Null => Prim::Null,
        EvalValue::Handle(value) => match program.kind(value) {
            ValueKind::Null => Prim::Null,
            ValueKind::Num(n) => Prim::Num(n),
            ValueKind::Bool(b) => Prim::Bool(b),
            ValueKind::String(s) => Prim::Str(s),
            _ => return Err("operand is not a primitive value".to_string()),
        },
    })
}

/// Wren truthiness: only `false` and `null` are falsey.
pub(super) fn truthy(p: &Prim) -> bool {
    !matches!(p, Prim::Bool(false) | Prim::Null)
}

/// Convert a `Prim` back to an `EvalValue`.
pub(super) fn prim_to_eval<V>(p: Prim) -> EvalValue<V> {
    match p {
        Prim::Num(n) => EvalValue::Num(n),
        Prim::Bool(b) => EvalValue::Bool(b),
        Prim::Str(s) => EvalValue::Str(s),
        Prim::Null => EvalValue::Null,
    }
}

/// Evaluate a binary operation on two primitive operands.
pub(super) fn eval_binary<V>(
    op: wren_syntax::ast::BinaryOp,
    l: Prim,
    r: Prim,
) -> Result<EvalValue<V>, String> {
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

/// Evaluate an expression that was entered for a frame.
pub(super) fn eval_expression<P: Program>(
    stop: &mut Stop<'_, P>,
    frame: P::Frame,
    expr: &str,
) -> Result<EvalOutcome, String> {
    let ast = parse_expression(expr)?;
    let value = eval_node(stop.program, frame, &ast)?;
    Ok(EvalOutcome {
        result: eval_value_to_string(stop.program, &value),
        var_ref: match value {
            EvalValue::Handle(value) => stop.value_ref(value),
            _ => 0,
        },
    })
}

/// Walk an expression AST node and return an `EvalValue`.
pub(super) fn eval_node<P: Program>(
    program: &P,
    frame: P::Frame,
    node: &wren_syntax::ast::Expr,
) -> Result<EvalValue<P::Value>, String> {
    use wren_syntax::ast::{ExprKind as K, UnaryOp};
    match &node.kind {
        K::Number(n) => Ok(EvalValue::Num(*n)),
        K::Bool(b) => Ok(EvalValue::Bool(*b)),
        K::Null => Ok(EvalValue::Null),
        K::String(bytes) => Ok(EvalValue::Str(String::from_utf8_lossy(bytes).into_owned())),
        K::Grouping(inner) => eval_node(program, frame, inner),
        K::Variable(name) => resolve_variable(program, frame, name)
            .map(EvalValue::Handle)
            .ok_or_else(|| format!("unknown variable '{name}'")),
        K::This => Ok(EvalValue::Handle(program.receiver(frame))),
        K::Field(name) => find_field(program, program.receiver(frame), name)
            .map(EvalValue::Handle)
            .ok_or_else(|| format!("no field '{name}'")),
        K::DotCall {
            receiver,
            method,
            args: None,
            block_arg: None,
            ..
        } => {
            let recv = expect_handle(eval_node(program, frame, receiver)?)?;
            // Property access: look up the instance field `_<method>`.
            let field = format!("_{method}");
            find_field(program, recv, &field)
                .map(EvalValue::Handle)
                .ok_or_else(|| format!("no field '{method}'"))
        }
        K::DotCall { .. } => Err("method calls are not supported in evaluate".to_string()),
        K::Subscript { receiver, args } if args.len() == 1 => {
            let recv = expect_handle(eval_node(program, frame, receiver)?)?;
            let index = eval_node(program, frame, &args[0])?;
            index_value(program, recv, index)
        }
        K::Unary { op, operand, .. } => {
            let v = to_prim(program, eval_node(program, frame, operand)?)?;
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
            let l = to_prim(program, eval_node(program, frame, left)?)?;
            if !truthy(&l) {
                Ok(prim_to_eval(l))
            } else {
                eval_node(program, frame, right)
            }
        }
        K::LogicalOr { left, right } => {
            let l = to_prim(program, eval_node(program, frame, left)?)?;
            if truthy(&l) {
                Ok(prim_to_eval(l))
            } else {
                eval_node(program, frame, right)
            }
        }
        K::Binary {
            left, op, right, ..
        } => {
            let l = to_prim(program, eval_node(program, frame, left)?)?;
            let r = to_prim(program, eval_node(program, frame, right)?)?;
            eval_binary(*op, l, r)
        }
        _ => Err("unsupported expression".to_string()),
    }
}

/// Search the variables of a frame, then those of its module, for `name`.
fn resolve_variable<P: Program>(program: &P, frame: P::Frame, name: &str) -> Option<P::Value> {
    let find = |variables: Vec<(String, P::Value)>| {
        let mut variables = variables.into_iter();
        variables.find(|(it, _)| it == name).map(|(_, value)| value)
    };
    find(program.locals(frame)).or_else(|| find(program.module_variables(frame)))
}

/// Look up a field by name, such as `_x`.
fn find_field<P: Program>(program: &P, object: P::Value, name: &str) -> Option<P::Value> {
    if !matches!(program.kind(object), ValueKind::Instance(_)) {
        return None;
    }
    // A field of a superclass can have the same name, and comes first.
    let mut fields = program.children(object).into_iter().rev();
    fields.find(|(it, _)| it == name).map(|(_, value)| value)
}

/// Index into a list or map value, returning the element as an `EvalValue::Handle`.
fn index_value<P: Program>(
    program: &P,
    receiver: P::Value,
    index: EvalValue<P::Value>,
) -> Result<EvalValue<P::Value>, String> {
    let element = match program.kind(receiver) {
        ValueKind::List(len) => {
            let index = match to_prim(program, index) {
                Ok(Prim::Num(n)) => n as i32,
                _ => return Err("list index must be a number".to_string()),
            };
            let position = usize::try_from(index).ok().filter(|&index| index < len);
            let Some(position) = position else {
                return Err(format!("index {index} out of bounds (length {len})"));
            };
            program.children(receiver).swap_remove(position).1
        }
        ValueKind::Map(_) => {
            // The names of the entries are their rendered keys.
            let key = eval_value_to_string(program, &index);
            let mut entries = program.children(receiver).into_iter();
            let entry = entries.find(|(it, _)| *it == key);
            entry.ok_or("key not found in map")?.1
        }
        _ => return Err("subscript requires a list or map".to_string()),
    };
    Ok(EvalValue::Handle(element))
}

/// Format a number like Wren's `toString`, which uses `%.14g`.
pub(super) fn format_wren_num(n: f64) -> String {
    if n.is_nan() {
        return "nan".to_string();
    }
    if n.is_infinite() {
        return if n < 0.0 { "-infinity" } else { "infinity" }.to_string();
    }
    let scientific = format!("{n:.13e}");
    let (digits, exponent) = scientific.split_once('e').expect("it has an exponent");
    let exponent: i32 = exponent.parse().expect("it is a number");
    let without_zeros = |text: &str| {
        if text.contains('.') {
            text.trim_end_matches('0').trim_end_matches('.').to_string()
        } else {
            text.to_string()
        }
    };
    if (-4..14).contains(&exponent) {
        without_zeros(&format!("{n:.*}", (13 - exponent) as usize))
    } else {
        let sign = if exponent < 0 { '-' } else { '+' };
        format!("{}e{sign}{:02}", without_zeros(digits), exponent.abs())
    }
}

/// Unwrap a `Handle` from an `EvalValue`, or error if it is a primitive.
fn expect_handle<V>(v: EvalValue<V>) -> Result<V, String> {
    match v {
        EvalValue::Handle(h) => Ok(h),
        _ => Err("expected an object, got a primitive value".to_string()),
    }
}

/// Render an `EvalValue` as a plain string.
pub(super) fn eval_value_to_string<P: Program>(program: &P, value: &EvalValue<P::Value>) -> String {
    let kind = match value {
        EvalValue::Handle(value) => return program.render(*value),
        EvalValue::Num(n) => ValueKind::Num(*n),
        EvalValue::Bool(b) => ValueKind::Bool(*b),
        EvalValue::Str(s) => ValueKind::String(s.clone()),
        EvalValue::Null => ValueKind::Null,
    };
    render_primitive(&kind).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::format_wren_num;

    #[test]
    fn numbers_look_like_in_wren() {
        for (number, text) in [
            (0.0, "0"),
            (-0.0, "-0"),
            (10.0, "10"),
            (0.1 + 0.2, "0.3"),
            (1.0 / 3.0, "0.33333333333333"),
            (-1234.5, "-1234.5"),
            (1e13, "10000000000000"),
            (1e14, "1e+14"),
            (99_999_999_999_999.9, "1e+14"),
            (1.5e300, "1.5e+300"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (f64::NEG_INFINITY, "-infinity"),
            (f64::NAN, "nan"),
        ] {
            assert_eq!(format_wren_num(number), text);
        }
    }
}
