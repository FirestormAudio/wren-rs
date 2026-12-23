//! The analyzer recurses over the AST. The parser bounds its depth so that this
//! is safe, which these check on the 2 MB stack of a test thread.

use wren_analyzer::{analyze, SymbolIndex};
use wren_syntax::parser::parse;

#[test]
fn deepest_accepted_code_can_be_analyzed() {
    let shapes: [fn(usize) -> String; 5] = [
        |n| format!("var a = {}1{}", "(".repeat(n), ")".repeat(n)),
        |n| format!("var a = 1{}", "+1".repeat(n)),
        |n| format!("var a = {}1{}", "Fn.new {".repeat(n), "}".repeat(n)),
        |n| format!("if (1) 1{}", " else if (1) 1".repeat(n)),
        |n| format!("{}1\n{}", "{\n".repeat(n), "}\n".repeat(n)),
    ];
    for shape in shapes {
        let deepest = (1..1100)
            .rev()
            .find(|&n| parse(&shape(n)).diagnostics.is_empty())
            .unwrap();
        let source = shape(deepest);
        analyze(&source);
        SymbolIndex::build(&parse(&source).module);
    }
}
