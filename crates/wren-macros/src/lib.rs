//! # wren-macros — Proc macros for ergonomic Wren FFI
//!
//! This crate provides derive and attribute macros that drastically reduce the
//! boilerplate required to expose Rust types as Wren foreign classes.
//!
//! ## Macros
//!
//! | Macro | Purpose |
//! |---|---|
//! | `WrenForeign` (derive) | Derive `WrenForeign` trait (allocation / finalization) |
//! | `#[wren_class]` | Mark a struct as a Wren foreign class and register it |
//! | `#[wren_methods]` | Generate Wren bindings for methods in an `impl` block |
//!
//! ## Example
//!
//! ```rust,ignore
//! use wren::prelude::*;
//!
//! #[wren_class]
//! #[derive(WrenForeign)]
//! struct Counter { value: i32 }
//!
//! #[wren_methods]
//! impl Counter {
//!     fn increment(&mut self) { self.value += 1; }
//! }
//! ```

use proc_macro::TokenStream;
use quote::quote;
use syn::{
    parse_macro_input, Attribute, DeriveInput, FnArg, ImplItem, ImplItemFn, ItemImpl, ItemStruct,
    Meta, ReturnType, Signature, Type,
};

/// Marker attribute for methods in a `#[wren_methods]` block.
///
/// This attribute does nothing on its own - it's only meaningful inside
/// a `#[wren_methods]` block where it marks methods for FFI generation.
///
/// See `wren_methods` for usage examples.
#[proc_macro_attribute]
pub fn wren(_attr: TokenStream, item: TokenStream) -> TokenStream {
    // This is a no-op - the actual work is done by wren_methods
    // We just need this so Rust knows #[wren] is a valid attribute
    item
}

/// Derive macro for implementing WrenForeign trait
///
/// Automatically implements the WrenForeign trait with a default allocator.
/// You can also provide a custom allocator by implementing `allocate` manually.
///
/// # Example
///
/// ```ignore
/// #[derive(WrenForeign, Default)]
/// struct Point {
///     x: f64,
///     y: f64,
/// }
/// ```
#[proc_macro_derive(WrenForeign, attributes(wren_allocate, wren))]
pub fn derive_wren_foreign(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    let name = &input.ident;

    // Check if there's a custom allocator attribute
    let has_custom_allocator = input
        .attrs
        .iter()
        .any(|attr| attr.path().is_ident("wren_allocate"));

    let allocate_impl = if has_custom_allocator {
        // #[wren_allocate] means the user will write their own `impl WrenForeign for T`.
        // Don't emit any WrenForeign impl block — the user supplies allocate() and
        // class_name() themselves.
        quote! {}
    } else {
        // Auto-generate the full WrenForeign impl using Default for allocate.
        let name_str = name.to_string();
        quote! {
            impl wren_core::foreign::WrenForeign for #name {
                fn allocate(_vm: &dyn wren_core::foreign::WrenSlotApi) -> wren_core::error::WrenResult<Self> {
                    Ok(Self::default())
                }

                fn class_name() -> &'static str {
                    #name_str
                }
            }
        }
    };

    // Extract fields with #[wren(getter)] attribute
    let mut field_getters = Vec::new();
    let mut field_names = Vec::new();
    if let syn::Data::Struct(data_struct) = &input.data {
        for field in &data_struct.fields {
            if let Some(field_name) = &field.ident {
                // Check if field has #[wren(getter)] attribute
                for attr in &field.attrs {
                    if attr.path().is_ident("wren") {
                        if let Ok(meta) = attr.meta.require_list() {
                            let tokens = meta.tokens.to_string();
                            if tokens.contains("getter") {
                                let getter_name = syn::Ident::new(
                                    &format!("__wren_getter_{field_name}"),
                                    field_name.span(),
                                );

                                field_names.push(field_name.to_string());

                                field_getters.push(quote! {
                                    fn #getter_name(vm: &dyn wren_core::foreign::WrenSlotApi) -> wren_core::error::WrenResult<()> {
                                        use wren_core::foreign::{FromSlot, ToSlot};
                                        let self_ptr = unsafe { vm.get_slot_foreign(0) };
                                        if self_ptr.is_null() {
                                            return Err(wren_core::error::WrenError::Foreign("Expected foreign object in slot 0".to_string()));
                                        }
                                        let self_ref = unsafe { &*(self_ptr as *const #name) };
                                        self_ref.#field_name.to_slot(vm, 0)?;
                                        Ok(())
                                    }

                                    method_registry.register(
                                        "main",
                                        stringify!(#name),
                                        false,
                                        stringify!(#field_name),
                                        wren_core::ForeignMethodFn::Plain(#getter_name),
                                    );
                                });
                            }
                        }
                    }
                }
            }
        }
    }

    let expanded = quote! {
        #allocate_impl

        impl #name {
            /// Register this foreign class with Wren (base - class and field getters only)
            ///
            /// # Note
            /// If you use `#[wren_methods]`, it will generate a `register()` method that calls
            /// this plus registers methods. If you don't use `#[wren_methods]`, call this method
            /// directly to register your class.
            ///
            /// # Arguments
            /// * `class_registry` - Registry for foreign class allocators
            /// * `method_registry` - Registry for foreign methods
            pub fn __register_base(
                class_registry: &mut wren_core::foreign::ForeignClassRegistry,
                method_registry: &mut wren_core::foreign::ForeignMethodRegistry,
            ) {
                use wren_core::foreign::{FromSlot, ToSlot};

                // Register class allocator
                class_registry.register(
                    "main",
                    stringify!(#name),
                    Self::wren_allocator(),
                    None, // No finalizer by default
                );

                // Register field getters
                #(#field_getters)*
            }

            /// Get the allocator function for this class
            fn wren_allocator() -> wren_core::ForeignMethodFn {
                wren_core::ForeignMethodFn::Closure(std::rc::Rc::new(|vm: &dyn wren_core::foreign::WrenSlotApi| {
                    let instance = Self::allocate(vm)?;
                    let size = std::mem::size_of::<Self>();
                    let data = unsafe { vm.set_slot_new_foreign(0, 0, size) };
                    unsafe {
                        std::ptr::write(data as *mut Self, instance);
                    }
                    Ok(())
                }))
            }

            /// Generate the base Wren foreign class declaration
            ///
            /// Returns the Wren code for declaring this class with constructor and field getters.
            /// If you use `#[wren_methods]`, call `to_wren()` instead which includes methods.
            pub fn __wren_declaration_base() -> String {
                let mut code = String::from("foreign class ");
                code.push_str(stringify!(#name));
                code.push_str(" {\n");
                code.push_str("    construct ");
                code.push_str(<#name as wren_core::foreign::WrenForeign>::constructor_signature());
                code.push_str(" {}\n");

                // Add field getters
                #(
                    code.push_str("    foreign ");
                    code.push_str(#field_names);
                    code.push_str("\n");
                )*

                code.push_str("}");
                code
            }
        }
    };

    TokenStream::from(expanded)
}

/// Attribute macro for marking a struct as a Wren foreign class
///
/// This generates the boilerplate for registering the class with Wren.
///
/// # Example
///
/// ```ignore
/// #[wren_class(name = "Counter")]
/// struct Counter {
///     value: f64
/// }
/// ```
#[proc_macro_attribute]
pub fn wren_class(attr: TokenStream, item: TokenStream) -> TokenStream {
    let item_struct = parse_macro_input!(item as ItemStruct);
    let struct_name = &item_struct.ident;

    // Parse attributes to get class name (optional)
    let class_name = if attr.is_empty() {
        struct_name.to_string()
    } else {
        // Try to parse name attribute
        let meta = parse_macro_input!(attr as Meta);
        if let Meta::NameValue(nv) = meta {
            if nv.path.is_ident("name") {
                if let syn::Expr::Lit(lit) = &nv.value {
                    if let syn::Lit::Str(s) = &lit.lit {
                        s.value()
                    } else {
                        struct_name.to_string()
                    }
                } else {
                    struct_name.to_string()
                }
            } else {
                struct_name.to_string()
            }
        } else {
            struct_name.to_string()
        }
    };

    let expanded = quote! {
        #item_struct

        impl #struct_name {
            /// Get the Wren class name
            pub fn wren_class_name() -> &'static str {
                #class_name
            }
        }
    };

    TokenStream::from(expanded)
}

/// Attribute macro for generating method bindings
///
/// Scans an impl block and generates foreign method wrappers for
/// methods marked with `#[wren]` attributes.
///
/// Supported attributes:
/// - `#[wren]` - Regular method
/// - `#[wren(name = "customName")]` - Custom Wren method name
/// - `#[wren(constructor)]` - Constructor method
/// - `#[wren(getter)]` - Getter method (no parentheses in Wren)
/// - `#[wren(static)]` - Static method
///
/// # Example
///
/// ```ignore
/// #[wren_methods]
/// impl Counter {
///     #[wren(constructor)]
///     fn new() -> Self {
///         Counter { value: 0.0 }
///     }
///     
///     #[wren]
///     fn increment(&mut self, amount: f64) {
///         self.value += amount;
///     }
///     
///     #[wren(getter)]
///     fn value(&self) -> f64 {
///         self.value
///     }
/// }
/// ```
#[proc_macro_attribute]
pub fn wren_methods(_attr: TokenStream, item: TokenStream) -> TokenStream {
    let item_impl = parse_macro_input!(item as ItemImpl);
    let self_ty = &item_impl.self_ty;

    // Extract methods marked with #[wren] attribute
    let mut method_registrations = Vec::new();
    let mut wrapper_functions = Vec::new();
    let mut method_signatures = Vec::new();

    for impl_item in &item_impl.items {
        if let ImplItem::Fn(method) = impl_item {
            // Check if method has #[wren] attribute
            if let Some(wren_config) = parse_wren_attribute(&method.attrs) {
                let method_name = &method.sig.ident;
                let wren_name = wren_config
                    .custom_name
                    .unwrap_or_else(|| method_name.to_string());
                let is_static = wren_config.is_static;
                let is_constructor = wren_config.is_constructor;
                let is_getter = wren_config.is_getter;

                // Generate signature for registration (with underscores)
                let signature = generate_signature(&method.sig, &wren_name, is_getter);

                // Generate signature for Wren source code (with parameter names)
                let base_wren_sig =
                    generate_wren_declaration_signature(&method.sig, &wren_name, is_getter);
                let wren_sig = if is_static {
                    format!("static {base_wren_sig}")
                } else {
                    base_wren_sig
                };
                method_signatures.push(wren_sig);

                // Generate wrapper function name
                let wrapper_name = syn::Ident::new(
                    &format!("__wren_wrapper_{}_{}", method_name, wrapper_functions.len()),
                    method_name.span(),
                );

                // Generate wrapper function
                let wrapper = generate_wrapper_function(
                    &wrapper_name,
                    method,
                    self_ty,
                    is_static,
                    is_constructor,
                );
                wrapper_functions.push(wrapper);

                // Generate registration call
                let module_name = "main"; // Could be configurable
                let class_name_expr = quote! { stringify!(#self_ty) };

                method_registrations.push(quote! {
                    method_registry.register(
                        #module_name,
                        #class_name_expr,
                        #is_static,
                        #signature,
                        wren_core::ForeignMethodFn::Plain(#wrapper_name),
                    );
                });
            }
        }
    }

    // Generate complete register method that includes methods
    let expanded = quote! {
        #item_impl

        impl #self_ty {
            /// Register this foreign class with Wren (with methods)
            pub fn register(
                class_registry: &mut wren_core::foreign::ForeignClassRegistry,
                method_registry: &mut wren_core::foreign::ForeignMethodRegistry,
            ) {
                use wren_core::foreign::{FromSlot, ToSlot};

                // Call the base registration (class + field getters)
                Self::__register_base(class_registry, method_registry);

                // Define wrapper functions inline
                #(#wrapper_functions)*

                // Register methods
                #(#method_registrations)*
            }

            /// Generate the complete Wren foreign class declaration
            ///
            /// Returns the Wren code for declaring this class with constructor,
            /// field getters, and all methods.
            ///
            /// # Example
            ///
            /// ```ignore
            /// let wren_code = Counter::to_wren();
            /// println!("{}", wren_code);
            /// // Prints:
            /// // foreign class Counter {
            /// //     construct new() {}
            /// //     foreign increment(_)
            /// //     foreign value
            /// // }
            /// ```
            pub fn to_wren() -> String {
                let mut code = Self::__wren_declaration_base();

                // Remove the closing brace to add methods
                if code.ends_with('}') {
                    code.pop();
                }

                // Add methods
                #(
                    code.push_str("    foreign ");
                    code.push_str(#method_signatures);
                    code.push_str("\n");
                )*

                code.push_str("}");
                code
            }
        }
    };

    TokenStream::from(expanded)
}

/// Configuration parsed from #[wren(...)] attribute
struct WrenMethodConfig {
    custom_name: Option<String>,
    is_static: bool,
    is_constructor: bool,
    is_getter: bool,
}

/// Parse #[wren(...)] attributes
fn parse_wren_attribute(attrs: &[Attribute]) -> Option<WrenMethodConfig> {
    for attr in attrs {
        if attr.path().is_ident("wren") {
            let mut config = WrenMethodConfig {
                custom_name: None,
                is_static: false,
                is_constructor: false,
                is_getter: false,
            };

            if let Ok(meta) = attr.meta.require_list() {
                // Collect the full token stream as a string so that multi-token
                // patterns like `name = "fooBar"` are handled correctly.
                let full = meta.tokens.to_string();

                if full.contains("constructor") {
                    config.is_constructor = true;
                }
                if full.contains("getter") {
                    config.is_getter = true;
                }
                if full.contains("static") {
                    config.is_static = true;
                }
                // Extract name = "value" — find the first quoted string after "name"
                if let Some(name_pos) = full.find("name") {
                    let after = &full[name_pos + 4..];
                    if let Some(q1) = after.find('"') {
                        let inner = &after[q1 + 1..];
                        if let Some(q2) = inner.find('"') {
                            config.custom_name = Some(inner[..q2].to_string());
                        }
                    }
                }
            }
            // Empty #[wren] (no parens) is also a valid no-op marker

            return Some(config);
        }
    }
    None
}

/// Generate Wren method signature from Rust function signature
fn generate_signature(sig: &Signature, method_name: &str, is_getter: bool) -> String {
    if is_getter {
        // Getters have no parentheses
        return method_name.to_string();
    }

    // Count parameters (excluding self)
    let param_count = sig
        .inputs
        .iter()
        .filter(|arg| !matches!(arg, FnArg::Receiver(_)))
        .count();

    if param_count == 0 {
        format!("{method_name}()")
    } else {
        let underscores = vec!["_"; param_count].join(",");
        format!("{method_name}({underscores})")
    }
}

/// Generate Wren method signature for source code declaration
fn generate_wren_declaration_signature(
    sig: &Signature,
    method_name: &str,
    is_getter: bool,
) -> String {
    if is_getter {
        // Getters have no parentheses
        return method_name.to_string();
    }

    // Extract parameter names (excluding self)
    let params: Vec<String> = sig
        .inputs
        .iter()
        .filter_map(|arg| {
            if let FnArg::Typed(pat_type) = arg {
                if let syn::Pat::Ident(pat_ident) = &*pat_type.pat {
                    return Some(pat_ident.ident.to_string());
                }
            }
            None
        })
        .collect();

    if params.is_empty() {
        format!("{method_name}()")
    } else {
        format!("{method_name}({})", params.join(", "))
    }
}

/// Generate wrapper function that handles slot API conversion
fn generate_wrapper_function(
    wrapper_name: &syn::Ident,
    method: &ImplItemFn,
    self_ty: &Type,
    is_static: bool,
    is_constructor: bool,
) -> proc_macro2::TokenStream {
    let method_name = &method.sig.ident;
    let sig = &method.sig;

    // Extract parameter types (excluding self)
    let params: Vec<_> = sig
        .inputs
        .iter()
        .filter_map(|arg| {
            if let FnArg::Typed(pat_type) = arg {
                Some(&pat_type.ty)
            } else {
                None
            }
        })
        .collect();

    // Generate slot extraction code for each parameter
    let param_extractions: Vec<_> = params
        .iter()
        .enumerate()
        .map(|(i, ty)| {
            let slot = i + 1; // Slot 0 is receiver or return value
            let arg_ident = syn::Ident::new(&format!("arg{i}"), proc_macro2::Span::call_site());
            quote! {
                let #arg_ident = <#ty>::from_slot(vm, #slot)?;
            }
        })
        .collect();

    let param_list: Vec<_> = (0..params.len())
        .map(|i| {
            let ident = syn::Ident::new(&format!("arg{i}"), proc_macro2::Span::call_site());
            quote! { #ident }
        })
        .collect();

    // Handle different method types
    let call_expr = if is_constructor {
        // Constructor: allocate foreign object and call constructor
        quote! {
            let instance = #self_ty::#method_name(#(#param_list),*);
            let size = std::mem::size_of::<#self_ty>();
            let data = unsafe { vm.set_slot_new_foreign(0, 0, size) };
            unsafe {
                std::ptr::write(data as *mut #self_ty, instance);
            }
        }
    } else if is_static {
        // Static method: call associated function
        let return_handling = if matches!(&sig.output, ReturnType::Default) {
            // void return
            quote! {
                #self_ty::#method_name(#(#param_list),*);
            }
        } else {
            quote! {
                let result = #self_ty::#method_name(#(#param_list),*);
                result.to_slot(vm, 0)?;
            }
        };

        quote! { #return_handling }
    } else {
        // Instance method: extract self from slot 0
        let self_extraction = quote! {
            let self_ptr = unsafe { vm.get_slot_foreign(0) };
            if self_ptr.is_null() {
                return Err(wren_core::error::WrenError::Foreign("Expected foreign object in slot 0".to_string()));
            }
            let self_ref = unsafe { &mut *(self_ptr as *mut #self_ty) };
        };

        let return_handling = if matches!(&sig.output, ReturnType::Default) {
            // void return
            quote! {
                self_ref.#method_name(#(#param_list),*);
            }
        } else {
            quote! {
                let result = self_ref.#method_name(#(#param_list),*);
                result.to_slot(vm, 0)?;
            }
        };

        quote! {
            #self_extraction
            #return_handling
        }
    };

    quote! {
        #[allow(non_snake_case)]
        fn #wrapper_name(vm: &dyn wren_core::foreign::WrenSlotApi) -> wren_core::error::WrenResult<()> {
            #(#param_extractions)*
            #call_expr
            Ok(())
        }
    }
}
