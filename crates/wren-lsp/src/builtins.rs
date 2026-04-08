//! Built-in Wren class method signatures for parameter-name inlay hints.
//!
//! When a method call's receiver is a known built-in class (like `System` or
//! `Fiber`), we return the parameter names so that inlay hints work even
//! without a user-defined declaration in the file.

/// A built-in method signature.
pub struct BuiltinSig {
    /// Class that owns the method.
    pub class: &'static str,
    /// Method name (without the class prefix).
    pub method: &'static str,
    /// Whether the method is static.
    #[allow(dead_code)]
    pub is_static: bool,
    /// Parameter names. Length also defines the expected arity.
    pub params: &'static [&'static str],
}

/// Look up parameter names for a built-in method.
///
/// `receiver_class` is the class name (e.g. `"System"`).
/// `method` is the method name (e.g. `"print"`).
/// `arity` is the number of arguments at the call site.
///
/// Returns `Some(&["param1", ...])` if there's a matching signature.
pub fn lookup(receiver_class: &str, method: &str, arity: usize) -> Option<&'static [&'static str]> {
    BUILTINS
        .iter()
        .find(|sig| {
            sig.class == receiver_class && sig.method == method && sig.params.len() == arity
        })
        .map(|sig| sig.params)
}

/// All built-in method signatures that have parameters (no-arg methods omitted).
static BUILTINS: &[BuiltinSig] = &[
    // ── Object ──────────────────────────────────────────────────────────
    BuiltinSig {
        class: "Object",
        method: "same",
        is_static: true,
        params: &["obj1", "obj2"],
    },
    BuiltinSig {
        class: "Object",
        method: "is",
        is_static: false,
        params: &["class"],
    },
    // ── Num ─────────────────────────────────────────────────────────────
    BuiltinSig {
        class: "Num",
        method: "fromString",
        is_static: true,
        params: &["value"],
    },
    BuiltinSig {
        class: "Num",
        method: "min",
        is_static: false,
        params: &["other"],
    },
    BuiltinSig {
        class: "Num",
        method: "max",
        is_static: false,
        params: &["other"],
    },
    BuiltinSig {
        class: "Num",
        method: "clamp",
        is_static: false,
        params: &["min", "max"],
    },
    BuiltinSig {
        class: "Num",
        method: "pow",
        is_static: false,
        params: &["power"],
    },
    BuiltinSig {
        class: "Num",
        method: "atan",
        is_static: false,
        params: &["x"],
    },
    // ── String ──────────────────────────────────────────────────────────
    BuiltinSig {
        class: "String",
        method: "fromCodePoint",
        is_static: true,
        params: &["codePoint"],
    },
    BuiltinSig {
        class: "String",
        method: "fromByte",
        is_static: true,
        params: &["byte"],
    },
    BuiltinSig {
        class: "String",
        method: "contains",
        is_static: false,
        params: &["search"],
    },
    BuiltinSig {
        class: "String",
        method: "endsWith",
        is_static: false,
        params: &["search"],
    },
    BuiltinSig {
        class: "String",
        method: "startsWith",
        is_static: false,
        params: &["search"],
    },
    BuiltinSig {
        class: "String",
        method: "indexOf",
        is_static: false,
        params: &["search"],
    },
    BuiltinSig {
        class: "String",
        method: "indexOf",
        is_static: false,
        params: &["search", "start"],
    },
    BuiltinSig {
        class: "String",
        method: "split",
        is_static: false,
        params: &["delimiter"],
    },
    BuiltinSig {
        class: "String",
        method: "replace",
        is_static: false,
        params: &["from", "to"],
    },
    BuiltinSig {
        class: "String",
        method: "trim",
        is_static: false,
        params: &["chars"],
    },
    BuiltinSig {
        class: "String",
        method: "trimEnd",
        is_static: false,
        params: &["chars"],
    },
    BuiltinSig {
        class: "String",
        method: "trimStart",
        is_static: false,
        params: &["chars"],
    },
    // ── List ────────────────────────────────────────────────────────────
    BuiltinSig {
        class: "List",
        method: "filled",
        is_static: true,
        params: &["size", "element"],
    },
    BuiltinSig {
        class: "List",
        method: "add",
        is_static: false,
        params: &["element"],
    },
    BuiltinSig {
        class: "List",
        method: "addAll",
        is_static: false,
        params: &["other"],
    },
    BuiltinSig {
        class: "List",
        method: "insert",
        is_static: false,
        params: &["index", "element"],
    },
    BuiltinSig {
        class: "List",
        method: "removeAt",
        is_static: false,
        params: &["index"],
    },
    BuiltinSig {
        class: "List",
        method: "remove",
        is_static: false,
        params: &["value"],
    },
    BuiltinSig {
        class: "List",
        method: "indexOf",
        is_static: false,
        params: &["value"],
    },
    BuiltinSig {
        class: "List",
        method: "swap",
        is_static: false,
        params: &["indexA", "indexB"],
    },
    BuiltinSig {
        class: "List",
        method: "sort",
        is_static: false,
        params: &["comparer"],
    },
    // ── Map ─────────────────────────────────────────────────────────────
    BuiltinSig {
        class: "Map",
        method: "containsKey",
        is_static: false,
        params: &["key"],
    },
    BuiltinSig {
        class: "Map",
        method: "remove",
        is_static: false,
        params: &["key"],
    },
    // ── Fiber ───────────────────────────────────────────────────────────
    BuiltinSig {
        class: "Fiber",
        method: "new",
        is_static: true,
        params: &["fn"],
    },
    BuiltinSig {
        class: "Fiber",
        method: "abort",
        is_static: true,
        params: &["message"],
    },
    BuiltinSig {
        class: "Fiber",
        method: "yield",
        is_static: true,
        params: &["value"],
    },
    BuiltinSig {
        class: "Fiber",
        method: "call",
        is_static: false,
        params: &["value"],
    },
    BuiltinSig {
        class: "Fiber",
        method: "transfer",
        is_static: false,
        params: &["value"],
    },
    BuiltinSig {
        class: "Fiber",
        method: "transferError",
        is_static: false,
        params: &["error"],
    },
    BuiltinSig {
        class: "Fiber",
        method: "try",
        is_static: false,
        params: &["value"],
    },
    // ── Fn ──────────────────────────────────────────────────────────────
    BuiltinSig {
        class: "Fn",
        method: "new",
        is_static: true,
        params: &["fn"],
    },
    // ── System ──────────────────────────────────────────────────────────
    BuiltinSig {
        class: "System",
        method: "print",
        is_static: true,
        params: &["object"],
    },
    BuiltinSig {
        class: "System",
        method: "printAll",
        is_static: true,
        params: &["sequence"],
    },
    BuiltinSig {
        class: "System",
        method: "write",
        is_static: true,
        params: &["object"],
    },
    BuiltinSig {
        class: "System",
        method: "writeAll",
        is_static: true,
        params: &["sequence"],
    },
    // ── Sequence (inherited by List, Map, String, Range) ────────────────
    BuiltinSig {
        class: "Sequence",
        method: "all",
        is_static: false,
        params: &["fn"],
    },
    BuiltinSig {
        class: "Sequence",
        method: "any",
        is_static: false,
        params: &["fn"],
    },
    BuiltinSig {
        class: "Sequence",
        method: "contains",
        is_static: false,
        params: &["element"],
    },
    BuiltinSig {
        class: "Sequence",
        method: "count",
        is_static: false,
        params: &["fn"],
    },
    BuiltinSig {
        class: "Sequence",
        method: "each",
        is_static: false,
        params: &["fn"],
    },
    BuiltinSig {
        class: "Sequence",
        method: "map",
        is_static: false,
        params: &["transformation"],
    },
    BuiltinSig {
        class: "Sequence",
        method: "skip",
        is_static: false,
        params: &["count"],
    },
    BuiltinSig {
        class: "Sequence",
        method: "take",
        is_static: false,
        params: &["count"],
    },
    BuiltinSig {
        class: "Sequence",
        method: "where",
        is_static: false,
        params: &["predicate"],
    },
    BuiltinSig {
        class: "Sequence",
        method: "reduce",
        is_static: false,
        params: &["fn"],
    },
    BuiltinSig {
        class: "Sequence",
        method: "reduce",
        is_static: false,
        params: &["accumulator", "fn"],
    },
    BuiltinSig {
        class: "Sequence",
        method: "join",
        is_static: false,
        params: &["separator"],
    },
    // ── Meta (optional module) ──────────────────────────────────────────
    BuiltinSig {
        class: "Meta",
        method: "getModuleVariables",
        is_static: true,
        params: &["module"],
    },
    BuiltinSig {
        class: "Meta",
        method: "compile",
        is_static: true,
        params: &["source"],
    },
    BuiltinSig {
        class: "Meta",
        method: "eval",
        is_static: true,
        params: &["source"],
    },
    // ── Random (optional module) ────────────────────────────────────────
    BuiltinSig {
        class: "Random",
        method: "new",
        is_static: true,
        params: &["seed"],
    },
    BuiltinSig {
        class: "Random",
        method: "int",
        is_static: false,
        params: &["end"],
    },
    BuiltinSig {
        class: "Random",
        method: "int",
        is_static: false,
        params: &["start", "end"],
    },
    BuiltinSig {
        class: "Random",
        method: "sample",
        is_static: false,
        params: &["list"],
    },
    BuiltinSig {
        class: "Random",
        method: "sample",
        is_static: false,
        params: &["list", "count"],
    },
    BuiltinSig {
        class: "Random",
        method: "shuffle",
        is_static: false,
        params: &["list"],
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_lookup_system_print() {
        let params = lookup("System", "print", 1).unwrap();
        assert_eq!(params, &["object"]);
    }

    #[test]
    fn test_lookup_fiber_new() {
        let params = lookup("Fiber", "new", 1).unwrap();
        assert_eq!(params, &["fn"]);
    }

    #[test]
    fn test_lookup_list_insert() {
        let params = lookup("List", "insert", 2).unwrap();
        assert_eq!(params, &["index", "element"]);
    }

    #[test]
    fn test_lookup_wrong_arity() {
        assert!(lookup("System", "print", 0).is_none());
        assert!(lookup("System", "print", 2).is_none());
    }

    #[test]
    fn test_lookup_unknown_class() {
        assert!(lookup("Bogus", "print", 1).is_none());
    }

    #[test]
    fn test_overloaded_string_indexof() {
        let p1 = lookup("String", "indexOf", 1).unwrap();
        assert_eq!(p1, &["search"]);
        let p2 = lookup("String", "indexOf", 2).unwrap();
        assert_eq!(p2, &["search", "start"]);
    }
}
