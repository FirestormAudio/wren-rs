//! Pass 6: Attribute placement checks.

use alloc::string::ToString;
use alloc::vec::Vec;

use wren_syntax::ast::*;
use wren_syntax::visitor::SyntaxVisitor;

use crate::AnalyzerDiagnostic;

pub(crate) struct AttributeChecker {
    pub(crate) diagnostics: Vec<AnalyzerDiagnostic>,
}

impl AttributeChecker {
    pub(crate) fn new() -> Self {
        Self {
            diagnostics: Vec::new(),
        }
    }
}

impl SyntaxVisitor for AttributeChecker {
    fn visit_definition(&mut self, def: &Definition) {
        if !def.attributes.is_empty() {
            match &def.kind {
                DefinitionKind::Class(_) => {}
                _ => {
                    for attr in &def.attributes {
                        self.diagnostics.push(AnalyzerDiagnostic {
                            message: "Attributes can only be specified before a class or a method"
                                .to_string(),
                            span: attr.span,
                            severity: Severity::Error,
                            related: None,
                        });
                    }
                }
            }
        }
        wren_syntax::visitor::walk_definition(self, def);
    }
}
