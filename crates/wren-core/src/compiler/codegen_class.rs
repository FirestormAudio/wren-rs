//! Class and method compilation
//!
//! This module handles AST → bytecode codegen for class declarations,
//! method definitions, foreign method stubs, constructor wrappers,
//! signature extraction, and runtime attribute emission.

use core::cell::RefCell;
use std::rc::Rc;

use wren_syntax::ast::*;
use wren_syntax::span::Span;

use crate::compiler::Instruction;
use crate::value::Value;

use super::types::MethodSignature;
use super::types::*;
use super::Compiler;

impl Compiler<'_> {
    // ─── Class Declaration ────────────────────────────────────────────

    pub(crate) fn compile_class_ast(&mut self, class: &ClassDecl, attributes: &[Attribute]) {
        let span = class.name_span;
        let line = self.line_for_span(span);

        if class.name.len() > 64 {
            self.error_at_span(span, "Variable name cannot be longer than 64 characters.");
        }

        // Save enclosing class
        let saved_enclosing_class = self.enclosing_class.take();

        // Class name constant
        let name_value = self.vm.new_string(&class.name);
        let name_constant = self.make_constant(name_value);
        self.emit_at(Instruction::Constant(name_constant), span);

        // Superclass (or default Object)
        if let Some(ref superclass) = class.superclass {
            self.compile_expr_ast(superclass);
        } else {
            self.load_core_variable("Object");
        }

        // Placeholder Class instruction (field count patched later)
        let class_instruction_index = self.bytecode.len();
        self.emit_at(Instruction::Class(0), span);

        // Define class variable
        let class_variable = if self.scope_depth >= 0 {
            let slot = self.locals.len();
            self.add_local(class.name.clone());
            ClassVariable::Local(slot)
        } else {
            let module_index = self.define_module_variable(&class.name, line);
            if module_index == -1 {
                self.error_at_span(
                    span,
                    &format!("Module variable '{}' is already defined", class.name),
                );
            } else {
                self.emit_at(Instruction::StoreModuleVar(module_index as u16), span);
                self.emit_at(Instruction::Pop, span);
            }
            ClassVariable::Module(module_index as usize)
        };

        // Create ClassInfo
        let class_info = if class.is_foreign {
            ClassInfo::new_foreign(class.name.clone(), class_variable)
        } else {
            ClassInfo::new(class.name.clone(), class_variable)
        };
        let class_info_rc = Rc::new(RefCell::new(class_info));

        // Store class attributes
        if !attributes.is_empty() {
            let attr_map = self.build_attribute_map(attributes);
            if let Some(map) = attr_map {
                class_info_rc.borrow_mut().class_attributes = Some(map);
            }
        }

        self.enclosing_class = Some(class_info_rc);

        // Push a local scope for static fields
        self.begin_scope();

        // Compile methods
        for method in &class.methods {
            self.compile_method_ast(method);
        }

        // Update Class instruction with actual field count, or replace
        // with ForeignClass for foreign classes.
        if class_instruction_index < self.bytecode.len() {
            if class.is_foreign {
                self.bytecode[class_instruction_index] = Instruction::ForeignClass;
            } else {
                let field_count = self
                    .enclosing_class
                    .as_ref()
                    .map_or(0, |c| c.borrow().fields.len());
                self.bytecode[class_instruction_index] = Instruction::Class(field_count as u8);
            }
        }

        #[cfg(feature = "debug")]
        {
            if crate::vm::debug::is_attached() {
                if let Some(class_info) = self.enclosing_class.as_ref() {
                    let fields = class_info.borrow().fields.clone();
                    self.debug_classes.push(DebugClass {
                        name: class.name.clone(),
                        fields,
                    });
                }
            }
        }

        // End static fields scope
        self.end_scope();

        // Emit ClassAttributes if any
        let has_attributes = self.enclosing_class.as_ref().is_some_and(|c| {
            let info = c.borrow();
            info.class_attributes.is_some() || !info.method_attr_list.is_empty()
        });

        if has_attributes {
            // Emit ClassAttributes object first, then load the class on top.
            // The C VM's CODE_END_CLASS expects: stackTop[-2] = attributes,
            // stackTop[-1] = class.
            self.emit_class_attributes();
            if let Some(class_rc) = &self.enclosing_class {
                let cv = class_rc.borrow().class_variable;
                match cv {
                    ClassVariable::Local(slot) => {
                        self.emit_at(Instruction::LoadLocal(slot as u8), span);
                    }
                    ClassVariable::Module(index) => {
                        self.emit_at(Instruction::LoadModuleVar(index as u16), span);
                    }
                }
            }
            self.emit_at(Instruction::SetClassAttributes, span);
        }

        // Reset attribute tracking
        self.num_attributes = 0;
        self.attributes = None;

        // Restore enclosing class
        self.enclosing_class = saved_enclosing_class;
    }

    // ─── Method Compilation ───────────────────────────────────────────

    fn compile_method_ast(&mut self, method: &MethodDef) {
        let span = method.span;

        // Store method attributes if any
        if !method.attributes.is_empty() {
            self.num_attributes += method.attributes.len();
            let attr_map = self.build_attribute_map(&method.attributes);
            if let Some(map) = attr_map {
                self.attributes = Some(map);
            }
        }

        // Build signature
        let (method_name, arity, sig_type, param_names) = self.extract_signature(&method.signature);

        let is_constructor = method.is_constructor;
        let is_static = method.is_static;
        let is_foreign = method.is_foreign;

        // Build codegen signature
        let method_sig_type = if is_constructor {
            MethodSignatureType::Initializer
        } else {
            match sig_type {
                SignatureKind::Getter(_) => MethodSignatureType::Getter,
                SignatureKind::Method { .. } => MethodSignatureType::Method,
                SignatureKind::Setter { .. } => MethodSignatureType::Setter,
                SignatureKind::Subscript { .. } => MethodSignatureType::Subscript,
                SignatureKind::SubscriptSetter { .. } => MethodSignatureType::SubscriptSetter,
                SignatureKind::Initializer { .. } => MethodSignatureType::Initializer,
            }
        };

        let signature = MethodSignature::new(method_name.clone(), method_sig_type, arity);
        let signature_string = signature.to_signature_string();

        // Check for duplicate methods
        if let Some(ref class_info) = self.enclosing_class {
            let mut info = class_info.borrow_mut();
            if info
                .methods
                .iter()
                .any(|(sig, sf)| sig == &signature_string && *sf == is_static)
            {
                drop(info);
                self.error_at_span(span, &format!("Duplicate method '{signature_string}'"));
            } else {
                info.methods.push((signature_string.clone(), is_static));
            }
        }

        // Store method attributes
        if self.num_attributes > 0 {
            if let Some(ref attrs) = self.attributes {
                if attrs.has_entries() {
                    if let Some(ref class_info) = self.enclosing_class {
                        let mut info = class_info.borrow_mut();
                        info.store_method_attributes(
                            self.vm,
                            &signature_string,
                            is_foreign,
                            is_static,
                            attrs,
                        );
                    }
                }
            }
            self.num_attributes = 0;
            self.attributes = None;
        }

        // Track initializer / static state
        if let Some(ref class_info) = self.enclosing_class {
            let mut info = class_info.borrow_mut();
            info.is_initializer = is_constructor;
            info.in_static = is_static;
            info.current_signature = Some(signature.clone());
        }

        // Register method symbol
        let symbol = self.vm.intern_method(&signature_string);

        // Handle foreign methods
        if is_foreign {
            self.compile_foreign_method_ast(&signature_string, is_static, symbol, span);
            // Reset class info state
            if let Some(ref class_info) = self.enclosing_class {
                let mut info = class_info.borrow_mut();
                info.is_initializer = false;
                info.current_signature = None;
                info.in_static = false;
            }
            self.num_attributes = 0;
            self.attributes = None;
            return;
        }

        // Compile method body
        let mut function = crate::objects::ObjFunction::new();
        function.arity = arity;
        function.name = Some(signature_string.clone());

        let parent_in_function = self.in_function;
        self.push_scope();

        // Slot 0 = 'this'
        self.locals[0] = Local {
            name: String::from("this"),
            depth: -1,
            is_upvalue: false,
        };

        self.begin_scope();

        // Add parameters as locals
        for name in &param_names {
            self.add_local(name.clone());
        }

        // Compile body
        let is_expression_body;
        match &method.body {
            Some(MethodBody::Expression(expr)) => {
                is_expression_body = true;
                self.compile_expr_ast(expr);
            }
            Some(MethodBody::Block(definitions)) => {
                is_expression_body = false;
                for def in definitions {
                    self.compile_definition_ast(def);
                }
            }
            None => {
                is_expression_body = false;
                // Empty body
            }
        }

        // Implicit return
        if is_constructor {
            if is_expression_body {
                self.emit_at(Instruction::Pop, span);
            }
            self.emit_at(Instruction::LoadLocal(0), span);
        } else if !is_expression_body {
            self.emit_at(Instruction::Null, span);
        }
        self.emit_at(Instruction::Return, span);

        let child_state = self.pop_scope();

        let mut body_bytecode = child_state.bytecode;
        let mut body_constants = child_state.constants;
        let mut body_spans = child_state.source_spans;

        // Run optimization passes on the method body.
        if !child_state.had_error {
            let intern_fn = |name: &str| -> u32 { self.vm.intern_method(name) };
            super::optimize::optimize_function_body(
                &mut body_bytecode,
                &mut body_constants,
                &mut body_spans,
                &intern_fn,
            );
        }

        function.instructions = body_bytecode;
        function.constants = body_constants;
        function.source_spans = body_spans;
        function.debug_locals = child_state.debug_locals;
        function.upvalue_count = child_state.num_upvalues;

        function.upvalue_captures = (0..child_state.num_upvalues)
            .map(|i| {
                let is_local = child_state.upvalues[i].is_local;
                let index = child_state.upvalues[i].index;
                let stack_index = if is_local {
                    LocalIndex(index).to_stack_slot(parent_in_function).0
                } else {
                    index
                };
                if is_local {
                    crate::objects::UpvalueCapture::Local(stack_index as u8)
                } else {
                    crate::objects::UpvalueCapture::Upvalue(stack_index as u8)
                }
            })
            .collect();

        // Merge child diagnostics back into parent
        self.diagnostics.extend(child_state.diagnostics);

        if child_state.had_error {
            self.had_error = true;
            if self.first_error_line == 0 {
                self.first_error_line = child_state.first_error_line;
            }
        }

        let function_value = self.vm.store_function(function);
        let constant_index = self.make_constant(function_value);
        self.emit_at(Instruction::Closure(constant_index), span);

        // Load class and emit MethodInstance/MethodStatic
        if symbol <= 0xffff {
            self.load_class_for_method(span);
            let method_instruction = if is_static {
                Instruction::MethodStatic(symbol as u16)
            } else {
                Instruction::MethodInstance(symbol as u16)
            };
            self.emit_at(method_instruction, span);
        } else {
            self.error_at_span(span, "Too many methods");
        }

        // Constructor wrapper
        if is_constructor {
            self.compile_constructor_wrapper_ast(&method_name, arity, symbol, span);
        }

        // Reset
        if let Some(ref class_info) = self.enclosing_class {
            let mut info = class_info.borrow_mut();
            info.is_initializer = false;
            info.current_signature = None;
            info.in_static = false;
        }
        self.num_attributes = 0;
        self.attributes = None;
    }

    /// Load the class for method binding.
    fn load_class_for_method(&mut self, span: Span) {
        if let Some(class_rc) = &self.enclosing_class {
            let cv = class_rc.borrow().class_variable;
            match cv {
                ClassVariable::Local(slot) => {
                    self.emit_at(Instruction::LoadLocal(slot as u8), span);
                }
                ClassVariable::Module(index) => {
                    self.emit_at(Instruction::LoadModuleVar(index as u16), span);
                }
            }
        } else {
            self.error_at_span(span, "No enclosing class for method");
        }
    }

    /// Compile a foreign method stub.
    fn compile_foreign_method_ast(
        &mut self,
        signature_string: &str,
        is_static: bool,
        symbol: u32,
        span: Span,
    ) {
        // Create string constant for the signature
        let sig_value = self.vm.new_string(signature_string);
        let constant_index = self.make_constant(sig_value);
        self.emit_at(Instruction::Constant(constant_index), span);

        // Try to resolve foreign binding
        let module_name = self
            .vm
            .current_module_name()
            .unwrap_or_else(|| String::from("main"));
        let class_name = self
            .enclosing_class
            .as_ref()
            .map(|c| c.borrow().name.clone())
            .unwrap_or_default();

        let mut found_foreign = false;
        if let Some(foreign_fn) =
            self.vm
                .resolve_foreign_method(&module_name, &class_name, is_static, signature_string)
        {
            self.vm.register_foreign_method(
                &module_name,
                &class_name,
                is_static,
                signature_string,
                foreign_fn,
            );
            found_foreign = true;
        }
        let _ = found_foreign;

        // Load class, bind method
        self.load_class_for_method(span);
        if is_static {
            self.emit_at(Instruction::MethodStatic(symbol as u16), span);
        } else {
            self.emit_at(Instruction::MethodInstance(symbol as u16), span);
        }
    }

    /// Compile the constructor wrapper (static method that creates instance and calls initializer).
    fn compile_constructor_wrapper_ast(
        &mut self,
        method_name: &str,
        arity: usize,
        init_symbol: u32,
        span: Span,
    ) {
        let constructor_signature = MethodSignature::new(
            String::from(method_name),
            MethodSignatureType::Method,
            arity,
        );
        let constructor_sig_string = constructor_signature.to_signature_string();
        let constructor_symbol = self.vm.intern_method(&constructor_sig_string);

        let mut constructor_fn = crate::objects::ObjFunction::new();
        constructor_fn.arity = arity;
        constructor_fn.name = Some(constructor_sig_string.clone());

        // Save and swap bytecode
        let saved_bytecode = core::mem::take(&mut self.bytecode);
        let saved_constants = core::mem::take(&mut self.constants);
        let saved_source_spans = core::mem::take(&mut self.source_spans);
        let saved_debug_locals = core::mem::take(&mut self.debug_locals);
        let saved_open_locals = core::mem::take(&mut self.open_locals);

        let is_foreign_class = self
            .enclosing_class
            .as_ref()
            .is_some_and(|c| c.borrow().is_foreign);

        if is_foreign_class {
            self.emit_at(Instruction::ForeignConstruct, span);
        } else {
            self.emit_at(Instruction::Construct, span);
        }

        let call_instruction = match arity {
            0 => Instruction::Call0(init_symbol as u16),
            1 => Instruction::Call1(init_symbol as u16),
            2 => Instruction::Call2(init_symbol as u16),
            3 => Instruction::Call3(init_symbol as u16),
            4 => Instruction::Call4(init_symbol as u16),
            5 => Instruction::Call5(init_symbol as u16),
            6 => Instruction::Call6(init_symbol as u16),
            7 => Instruction::Call7(init_symbol as u16),
            8 => Instruction::Call8(init_symbol as u16),
            9 => Instruction::Call9(init_symbol as u16),
            10 => Instruction::Call10(init_symbol as u16),
            11 => Instruction::Call11(init_symbol as u16),
            12 => Instruction::Call12(init_symbol as u16),
            13 => Instruction::Call13(init_symbol as u16),
            14 => Instruction::Call14(init_symbol as u16),
            15 => Instruction::Call15(init_symbol as u16),
            16 => Instruction::Call16(init_symbol as u16),
            _ => {
                self.error_at_span(span, "Too many constructor parameters");
                Instruction::Call0(init_symbol as u16)
            }
        };
        self.emit_at(call_instruction, span);
        self.emit_at(Instruction::Return, span);

        let mut ctor_bytecode = core::mem::take(&mut self.bytecode);
        let mut ctor_constants = core::mem::take(&mut self.constants);
        let mut ctor_spans = core::mem::take(&mut self.source_spans);
        // The synthetic constructor wrapper declares no locals, so there should
        // be nothing still open when we take its debug info.
        debug_assert!(self.open_locals.is_empty());
        let ctor_debug_locals = core::mem::take(&mut self.debug_locals);

        // Run optimization passes on the constructor wrapper body.
        {
            let intern_fn = |name: &str| -> u32 { self.vm.intern_method(name) };
            super::optimize::optimize_function_body(
                &mut ctor_bytecode,
                &mut ctor_constants,
                &mut ctor_spans,
                &intern_fn,
            );
        }

        constructor_fn.instructions = ctor_bytecode;
        constructor_fn.constants = ctor_constants;
        constructor_fn.source_spans = ctor_spans;
        constructor_fn.debug_locals = ctor_debug_locals;
        constructor_fn.upvalue_count = 0;

        // Restore
        self.bytecode = saved_bytecode;
        self.constants = saved_constants;
        self.source_spans = saved_source_spans;
        self.debug_locals = saved_debug_locals;
        self.open_locals = saved_open_locals;

        let constructor_value = self.vm.store_function(constructor_fn);
        let constructor_constant = self.make_constant(constructor_value);
        self.emit_at(Instruction::Closure(constructor_constant), span);

        if constructor_symbol <= 0xffff {
            self.load_class_for_method(span);
            self.emit_at(Instruction::MethodStatic(constructor_symbol as u16), span);
        } else {
            self.error_at_span(span, "Too many methods");
        }
    }

    // ─── Signature extraction ─────────────────────────────────────────

    /// Extract (name, arity, sig_type, param_names) from a method signature.
    pub(crate) fn extract_signature(
        &self,
        sig: &wren_syntax::ast::MethodSignature,
    ) -> (String, usize, SignatureKind, Vec<String>) {
        match &sig.kind {
            SignatureKind::Getter(name) => (name.clone(), 0, sig.kind.clone(), Vec::new()),
            SignatureKind::Method { name, params } => {
                let names: Vec<String> = params.iter().map(|p| p.name.clone()).collect();
                (name.clone(), params.len(), sig.kind.clone(), names)
            }
            SignatureKind::Setter { name, param } => {
                (name.clone(), 1, sig.kind.clone(), vec![param.name.clone()])
            }
            SignatureKind::Subscript { params } => {
                let names: Vec<String> = params.iter().map(|p| p.name.clone()).collect();
                (String::new(), params.len(), sig.kind.clone(), names)
            }
            SignatureKind::SubscriptSetter {
                params,
                value_param,
            } => {
                let mut names: Vec<String> = params.iter().map(|p| p.name.clone()).collect();
                names.push(value_param.name.clone());
                (String::new(), params.len() + 1, sig.kind.clone(), names)
            }
            SignatureKind::Initializer { name, params } => {
                let names: Vec<String> = params.iter().map(|p| p.name.clone()).collect();
                (name.clone(), params.len(), sig.kind.clone(), names)
            }
        }
    }

    // ─── Attribute map building ───────────────────────────────────────

    /// Build an `AttributeMap` from AST attributes (only runtime attributes are stored).
    pub(crate) fn build_attribute_map(&mut self, attributes: &[Attribute]) -> Option<AttributeMap> {
        let mut has_runtime = false;
        for attr in attributes {
            if attr.is_runtime {
                has_runtime = true;
                break;
            }
        }
        if !has_runtime {
            self.num_attributes += attributes.len();
            return None;
        }

        let mut map = AttributeMap::new();

        for attr in attributes {
            if !attr.is_runtime {
                continue;
            }
            match &attr.kind {
                AttributeKind::Simple { key, value } => {
                    let key_val = self.vm.new_string(key);
                    let val = match value {
                        Some(v) => self.attribute_literal_to_value(v),
                        None => Value::Null,
                    };
                    // Add to the "null" group (ungrouped attributes)
                    map.add(Value::Null, key_val, val);
                }
                AttributeKind::Group { group, entries } => {
                    let group_val = self.vm.new_string(group);
                    for entry in entries {
                        let key_val = self.vm.new_string(&entry.key);
                        let val = match &entry.value {
                            Some(v) => self.attribute_literal_to_value(v),
                            None => Value::Null,
                        };
                        map.add(group_val, key_val, val);
                    }
                }
            }
        }

        Some(map)
    }

    fn attribute_literal_to_value(&self, v: &AttributeValue) -> Value {
        match v {
            AttributeValue::Bool(b) => {
                if *b {
                    Value::True
                } else {
                    Value::False
                }
            }
            AttributeValue::Number(n) => Value::Number(*n),
            AttributeValue::String(s) | AttributeValue::Name(s) => self.vm.new_string(s),
        }
    }

    // ── Attribute emission ───────────────────────────────────────────

    /// Emit code to construct ClassAttributes at runtime
    pub(crate) fn emit_class_attributes(&mut self) {
        // Check if there are any attributes to emit
        let class_attrs = self
            .enclosing_class
            .as_ref()
            .and_then(|c| c.borrow().class_attributes.clone());
        let method_attr_list: Vec<(Value, AttributeMap)> = self
            .enclosing_class
            .as_ref()
            .map(|c| c.borrow().method_attr_list.clone())
            .unwrap_or_default();

        // Load ClassAttributes class
        self.load_core_variable("ClassAttributes");

        // Emit class attributes map (or null)
        if let Some(ref attrs) = class_attrs {
            self.emit_attribute_map(attrs);
        } else {
            self.emit_instruction(Instruction::Null);
        }

        // Emit method attributes map (or null)
        if !method_attr_list.is_empty() {
            self.emit_method_attributes_map(&method_attr_list);
        } else {
            self.emit_instruction(Instruction::Null);
        }

        // Call ClassAttributes.new(class_attrs, method_attrs)
        let new_sym = self.vm.intern_method("new(_,_)");
        self.emit_instruction(Instruction::Call2(new_sym as u16));
    }

    /// Emit code to construct a method attributes map at runtime
    /// Structure: {signature: {group: {key: [values]}}}
    pub(crate) fn emit_method_attributes_map(
        &mut self,
        method_attr_list: &[(Value, AttributeMap)],
    ) {
        // Create the result map
        self.load_core_variable("Map");
        let new_sym = self.vm.intern_method("new()");
        self.emit_instruction(Instruction::Call0(new_sym as u16));

        // Populate with method signatures -> attribute maps
        for (signature_key, attrs) in method_attr_list {
            // Push the signature key
            let sig_const = self.make_constant(*signature_key);
            self.emit_instruction(Instruction::Constant(sig_const));

            // Emit the attributes map for this method
            self.emit_attribute_map(attrs);

            // Call result_map.addCore_(signature, attrs_map) — returns the map
            let add2_sym = self.vm.intern_method("addCore_(_,_)");
            self.emit_instruction(Instruction::Call2(add2_sym as u16));
        }
    }

    /// Emit code to construct an attribute map at runtime
    pub(crate) fn emit_attribute_map(&mut self, attributes: &AttributeMap) {
        // Create the result map
        self.load_core_variable("Map");
        let new_sym = self.vm.intern_method("new()");
        self.emit_instruction(Instruction::Call0(new_sym as u16));

        // Populate the map with attribute data
        for group in &attributes.groups {
            // Push the group key
            let group_const = self.make_constant(group.key);
            self.emit_instruction(Instruction::Constant(group_const));

            // Create a new map for this group
            self.load_core_variable("Map");
            self.emit_instruction(Instruction::Call0(new_sym as u16));

            // Populate the group map with entries
            for entry in &group.entries {
                // Push the attribute key
                let key_const = self.make_constant(entry.key);
                self.emit_instruction(Instruction::Constant(key_const));

                // Create a list for the values
                self.load_core_variable("List");
                self.emit_instruction(Instruction::Call0(new_sym as u16));

                // Add each value to the list using addCore_ (returns receiver)
                let add_sym = self.vm.intern_method("addCore_(_)");
                for &value in &entry.values {
                    let val_const = self.make_constant(value);
                    self.emit_instruction(Instruction::Constant(val_const));
                    self.emit_instruction(Instruction::Call1(add_sym as u16));
                }

                // Call group_map.addCore_(attr_key, attr_list) — returns the map
                let add2_sym = self.vm.intern_method("addCore_(_,_)");
                self.emit_instruction(Instruction::Call2(add2_sym as u16));
            }

            // Call result_map.addCore_(group_key, group_map) — returns the map
            let add2_sym = self.vm.intern_method("addCore_(_,_)");
            self.emit_instruction(Instruction::Call2(add2_sym as u16));
        }

        // The result map is now on the stack
    }
}
