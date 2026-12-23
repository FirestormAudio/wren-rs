//! # wren-macros — Proc macros for ergonomic Wren FFI
//!
//! These macros expose Rust types to Wren as foreign classes. Use them through
//! the `wren` crate, or together with `wren-core`.
//!
//! | Macro | Purpose |
//! |---|---|
//! | `#[derive(WrenForeign)]` | Make a struct usable as a foreign class |
//! | `#[wren_methods]` | Generate bindings for the methods in an `impl` block |
//! | `#[wren]` | Mark a method in such a block as visible to Wren |
//!
//! ## Example
//!
//! ```rust,ignore
//! use wren::prelude::*;
//!
//! #[derive(WrenForeign)]
//! struct Counter { value: f64 }
//!
//! #[wren_methods]
//! impl Counter {
//!     #[wren(constructor)]
//!     fn new(value: f64) -> Self { Self { value } }
//!
//!     #[wren]
//!     fn increment(&mut self) { self.value += 1.0; }
//! }
//! ```

use proc_macro::TokenStream;
use proc_macro2::TokenStream as Tokens;
use proc_macro_crate::{crate_name, FoundCrate};
use quote::{format_ident, quote};
use syn::spanned::Spanned;
use syn::{
    parse_macro_input, Attribute, Data, DeriveInput, Error, FnArg, ImplItem, ImplItemFn, ItemImpl,
    LitStr, Pat, Result, ReturnType, Type,
};

/// Marks a method in a [`#[wren_methods]`](macro@wren_methods) block as visible
/// to Wren. It does nothing on its own.
#[proc_macro_attribute]
pub fn wren(_attr: TokenStream, item: TokenStream) -> TokenStream {
    item
}

/// Makes a struct usable as a Wren foreign class.
///
/// Objects are created by the method marked `#[wren(constructor)]`, or with
/// `Default` if there is none.
///
/// # Options
///
/// - `#[wren_class(name = "Name")]` on the struct: the class name in Wren.
///   Defaults to the name of the struct.
/// - `#[wren_class(module = "module")]` on the struct: the module that declares
///   the class. Defaults to `"main"`.
/// - `#[wren_allocate]` on the struct: do not implement the `WrenForeign` trait,
///   so that you can.
/// - `#[wren(getter)]` on a field: make the field readable from Wren.
///
/// # Example
///
/// ```ignore
/// #[derive(WrenForeign, Default)]
/// #[wren_class(name = "Vec2", module = "math")]
/// struct Point {
///     #[wren(getter)]
///     x: f64,
///     #[wren(getter)]
///     y: f64,
/// }
/// ```
#[proc_macro_derive(WrenForeign, attributes(wren_allocate, wren_class, wren))]
pub fn derive_wren_foreign(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    expand_derive(&input)
        .unwrap_or_else(Error::into_compile_error)
        .into()
}

/// Generates Wren bindings for the methods in an `impl` block that are marked
/// with `#[wren]`.
///
/// This adds two functions to the type: `register`, which adds the class and its
/// methods to the registries, and `to_wren`, which returns the declaration of
/// the class in Wren.
///
/// # Options
///
/// - `#[wren]`: an instance method.
/// - `#[wren(static)]`: a static method.
/// - `#[wren(getter)]`: a getter, which Wren calls without parentheses.
/// - `#[wren(constructor)]`: creates the objects. There can only be one, and it
///   returns `Self` or a `Result`.
/// - `name = "name"`, alone or with the others: the name in Wren. Defaults to
///   the name of the method.
///
/// If a method returns an `Err`, the fiber that called it is aborted.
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
    let item = parse_macro_input!(item as ItemImpl);
    expand_methods(&item)
        .unwrap_or_else(|error| {
            // Keep the methods, so that using them is not an error as well.
            let error = error.into_compile_error();
            quote!(#item #error)
        })
        .into()
}

/// The path of the crate that the generated code uses, which is either `wren`
/// or `wren-core` depending on what the calling crate depends on.
fn runtime() -> Result<Tokens> {
    for name in ["wren", "wren-core"] {
        let ident = match crate_name(name) {
            Ok(FoundCrate::Itself) => format_ident!("{}", name.replace('-', "_")),
            Ok(FoundCrate::Name(name)) => format_ident!("{name}"),
            Err(_) => continue,
        };
        return Ok(quote!(::#ident));
    }
    Err(Error::new(
        proc_macro2::Span::call_site(),
        "the Wren macros need `wren` or `wren-core` as a dependency",
    ))
}

// ── derive(WrenForeign) ────────────────────────────────────────────────

fn expand_derive(input: &DeriveInput) -> Result<Tokens> {
    let krate = runtime()?;
    let name = &input.ident;

    let Data::Struct(data) = &input.data else {
        return Err(Error::new(
            name.span(),
            "`WrenForeign` can only be derived for structs; implement the trait for other types",
        ));
    };

    let mut class_name = name.to_string();
    let mut module_name = String::from("main");
    for attr in &input.attrs {
        if attr.path().is_ident("wren_class") {
            attr.parse_nested_meta(|meta| {
                let target = if meta.path.is_ident("name") {
                    &mut class_name
                } else if meta.path.is_ident("module") {
                    &mut module_name
                } else {
                    return Err(meta.error("expected `name` or `module`"));
                };
                *target = meta.value()?.parse::<LitStr>()?.value();
                Ok(())
            })?;
        }
    }

    let custom = input
        .attrs
        .iter()
        .any(|attr| attr.path().is_ident("wren_allocate"));
    let foreign_impl = (!custom).then(|| {
        quote! {
            impl #krate::foreign::WrenForeign for #name {
                fn allocate(
                    vm: &dyn #krate::foreign::WrenSlotApi,
                ) -> #krate::error::WrenResult<Self> {
                    // `#[wren_methods]` defines inherent items with these names
                    // if there is a constructor, and those take precedence.
                    #[allow(unused_imports)]
                    use #krate::foreign::DefaultConstructor as _;
                    Self::__wren_construct(vm)
                }

                fn class_name() -> &'static str {
                    #class_name
                }

                fn module_name() -> &'static str {
                    #module_name
                }

                fn constructor_signature() -> &'static str {
                    #[allow(unused_imports)]
                    use #krate::foreign::DefaultConstructor as _;
                    Self::__WREN_CONSTRUCTOR
                }
            }
        }
    });

    let mut getters = Vec::new();
    let mut getter_names = Vec::new();
    for field in &data.fields {
        let Some(options) = Options::parse(&field.attrs)? else {
            continue;
        };
        let Some(ident) = &field.ident else {
            return Err(Error::new(field.span(), "a getter needs a named field"));
        };
        if !matches!(options.kind, Kind::Getter) {
            return Err(Error::new(field.span(), "fields can only be getters"));
        }
        let wren_name = options.name.unwrap_or_else(|| ident.to_string());
        getters.push(quote! {
            method_registry.register(
                <Self as #krate::foreign::WrenForeign>::module_name(),
                <Self as #krate::foreign::WrenForeign>::class_name(),
                false,
                #wren_name,
                #krate::ForeignMethodFn::Plain(|vm| {
                    let this = #krate::foreign::foreign_ptr::<#name>(vm, 0)?;
                    // SAFETY: the pointer was type-checked and the receiver is alive.
                    let this = unsafe { &*this };
                    #krate::foreign::ToSlot::to_slot(&this.#ident, vm, 0)?;
                    Ok(())
                }),
            );
        });
        getter_names.push(wren_name);
    }

    Ok(quote! {
        #foreign_impl

        impl #name {
            /// Register the class and its field getters. The `register` function
            /// from `#[wren_methods]` does this as well.
            pub fn __register_base(
                class_registry: &mut #krate::foreign::ForeignClassRegistry,
                method_registry: &mut #krate::foreign::ForeignMethodRegistry,
            ) {
                class_registry.register_type::<Self>(
                    <Self as #krate::foreign::WrenForeign>::module_name(),
                    <Self as #krate::foreign::WrenForeign>::class_name(),
                );
                #(#getters)*
            }

            /// The Wren declaration of the class with its field getters. The
            /// `to_wren` function from `#[wren_methods]` includes the methods.
            pub fn __wren_declaration_base() -> ::std::string::String {
                let mut code = ::std::format!(
                    "foreign class {} {{\n    construct {} {{}}\n",
                    <Self as #krate::foreign::WrenForeign>::class_name(),
                    <Self as #krate::foreign::WrenForeign>::constructor_signature(),
                );
                #(
                    code.push_str("    foreign ");
                    code.push_str(#getter_names);
                    code.push_str("\n");
                )*
                code.push_str("}");
                code
            }
        }
    })
}

// ── #[wren_methods] ────────────────────────────────────────────────────

fn expand_methods(item: &ItemImpl) -> Result<Tokens> {
    let krate = runtime()?;
    let self_ty = &item.self_ty;

    let mut constructor = None;
    let mut registrations = Vec::new();
    let mut declarations = Vec::new();
    for impl_item in &item.items {
        let ImplItem::Fn(method) = impl_item else {
            continue;
        };
        let Some(options) = Options::parse(&method.attrs)? else {
            continue;
        };
        let binding = Binding::new(method, options)?;
        if matches!(binding.kind, Kind::Constructor) {
            if constructor.is_some() {
                return Err(Error::new(
                    method.sig.span(),
                    "a foreign class can only have one constructor",
                ));
            }
            constructor = Some(binding.construct(&krate));
        } else {
            registrations.push(binding.register(&krate, self_ty));
            declarations.push(binding.declaration());
        }
    }

    Ok(quote! {
        #item

        impl #self_ty {
            #constructor

            /// Add this class and its methods to the registries.
            pub fn register(
                class_registry: &mut #krate::foreign::ForeignClassRegistry,
                method_registry: &mut #krate::foreign::ForeignMethodRegistry,
            ) {
                Self::__register_base(class_registry, method_registry);
                #(#registrations)*
            }

            /// The declaration of this class in Wren.
            pub fn to_wren() -> ::std::string::String {
                let mut code = Self::__wren_declaration_base();
                // Continue before the closing brace.
                code.pop();
                #(
                    code.push_str("    foreign ");
                    code.push_str(#declarations);
                    code.push_str("\n");
                )*
                code.push_str("}");
                code
            }
        }
    })
}

/// What a method or field is in Wren.
#[derive(Clone, Copy)]
enum Kind {
    Method,
    Static,
    Getter,
    StaticGetter,
    Constructor,
}

/// The contents of `#[wren(...)]`.
struct Options {
    kind: Kind,
    name: Option<String>,
}

impl Options {
    /// Returns `None` if there is no `#[wren]` attribute.
    fn parse(attrs: &[Attribute]) -> Result<Option<Self>> {
        let Some(attr) = attrs.iter().find(|attr| attr.path().is_ident("wren")) else {
            return Ok(None);
        };
        let (mut is_static, mut getter, mut constructor, mut name) = (false, false, false, None);
        if attr.meta.require_path_only().is_err() {
            attr.parse_nested_meta(|meta| {
                if meta.path.is_ident("static") {
                    is_static = true;
                } else if meta.path.is_ident("getter") {
                    getter = true;
                } else if meta.path.is_ident("constructor") {
                    constructor = true;
                } else if meta.path.is_ident("name") {
                    name = Some(meta.value()?.parse::<LitStr>()?.value());
                } else {
                    return Err(meta
                        .error("expected `static`, `getter`, `constructor` or `name = \"...\"`"));
                }
                Ok(())
            })?;
        }
        let kind = match (is_static, getter, constructor) {
            (false, false, false) => Kind::Method,
            (true, false, false) => Kind::Static,
            (false, true, false) => Kind::Getter,
            (true, true, false) => Kind::StaticGetter,
            (false, false, true) => Kind::Constructor,
            _ => {
                return Err(Error::new(
                    attr.span(),
                    "a constructor cannot be static or a getter",
                ))
            }
        };
        Ok(Some(Self { kind, name }))
    }
}

/// A method and how it appears in Wren.
struct Binding<'a> {
    method: &'a ImplItemFn,
    kind: Kind,
    name: String,
    /// The parameters after the receiver.
    params: Vec<(String, &'a Type)>,
}

impl<'a> Binding<'a> {
    fn new(method: &'a ImplItemFn, options: Options) -> Result<Self> {
        let sig = &method.sig;
        let kind = options.kind;
        let needs_receiver = matches!(kind, Kind::Method | Kind::Getter);
        if needs_receiver && sig.receiver().is_none() {
            return Err(Error::new(
                sig.span(),
                "without a `self` parameter this has to be `#[wren(static)]` or \
                 `#[wren(constructor)]`",
            ));
        }
        if let (false, Some(receiver)) = (needs_receiver, sig.receiver()) {
            return Err(Error::new(
                receiver.span(),
                "static methods and constructors have no `self` parameter",
            ));
        }

        let params: Vec<_> = sig
            .inputs
            .iter()
            .filter_map(|arg| match arg {
                FnArg::Receiver(_) => None,
                FnArg::Typed(param) => Some(param),
            })
            .enumerate()
            .map(|(index, param)| {
                let name = match &*param.pat {
                    // `_` alone would be a pattern, but `_name` is a field in Wren.
                    Pat::Ident(pat) if !pat.ident.to_string().starts_with('_') => {
                        pat.ident.to_string()
                    }
                    _ => format!("arg{index}"),
                };
                (name, &*param.ty)
            })
            .collect();
        if matches!(kind, Kind::Getter | Kind::StaticGetter) && !params.is_empty() {
            return Err(Error::new(
                sig.inputs.span(),
                "a getter cannot have parameters",
            ));
        }

        Ok(Self {
            method,
            kind,
            name: options.name.unwrap_or_else(|| sig.ident.to_string()),
            params,
        })
    }

    fn is_static(&self) -> bool {
        matches!(self.kind, Kind::Static | Kind::StaticGetter)
    }

    /// The name followed by `params`, unless this is a getter.
    fn with_params(&self, params: &str) -> String {
        match self.kind {
            Kind::Getter | Kind::StaticGetter => self.name.clone(),
            _ => format!("{}({params})", self.name),
        }
    }

    /// How the method is declared in Wren, such as `add(a, b)`.
    fn declaration(&self) -> String {
        let names: Vec<_> = self.params.iter().map(|(name, _)| name.as_str()).collect();
        let prefix = if self.is_static() { "static " } else { "" };
        format!("{prefix}{}", self.with_params(&names.join(", ")))
    }

    /// Code that reads the arguments, and the names it gives them.
    fn arguments(&self, krate: &Tokens) -> (Tokens, Vec<proc_macro2::Ident>) {
        let names: Vec<_> = (0..self.params.len())
            .map(|index| format_ident!("arg{index}"))
            .collect();
        let types = self.params.iter().map(|(_, ty)| ty);
        // Slot 0 is the receiver.
        let slots = 1..=self.params.len();
        let code = quote! {
            #(let #names = <#types as #krate::foreign::FromSlot>::from_slot(vm, #slots)?;)*
        };
        (code, names)
    }

    /// A `?` if the method returns a `Result`, which can only be told by name.
    fn question_mark(&self) -> Option<Tokens> {
        let ReturnType::Type(_, ty) = &self.method.sig.output else {
            return None;
        };
        let Type::Path(path) = &**ty else {
            return None;
        };
        let name = path.path.segments.last()?.ident.to_string();
        name.ends_with("Result").then(|| quote!(?))
    }

    /// The items that override `DefaultConstructor`.
    fn construct(&self, krate: &Tokens) -> Tokens {
        let method = &self.method.sig.ident;
        let declaration = self.declaration();
        let (read, args) = self.arguments(krate);
        let question_mark = self.question_mark();
        quote! {
            #[doc(hidden)]
            const __WREN_CONSTRUCTOR: &'static str = #declaration;

            #[doc(hidden)]
            fn __wren_construct(
                vm: &dyn #krate::foreign::WrenSlotApi,
            ) -> #krate::error::WrenResult<Self> {
                #read
                let value = Self::#method(#(#args),*) #question_mark;
                Ok(value)
            }
        }
    }

    /// Code that adds the method to `method_registry`.
    fn register(&self, krate: &Tokens, self_ty: &Type) -> Tokens {
        let method = &self.method.sig.ident;
        let is_static = self.is_static();
        let signature = self.with_params(&vec!["_"; self.params.len()].join(","));
        let (read, args) = self.arguments(krate);
        let call = if is_static {
            quote!(<#self_ty>::#method(#(#args),*))
        } else {
            quote! {{
                let this = #krate::foreign::foreign_ptr::<#self_ty>(vm, 0)?;
                // SAFETY: the pointer was type-checked and the receiver is alive.
                // Arguments are copies, so nothing else refers to the value.
                let this = unsafe { &mut *this };
                this.#method(#(#args),*)
            }}
        };
        let question_mark = self.question_mark();
        let body = if matches!(self.method.sig.output, ReturnType::Default) {
            quote!(#call;)
        } else {
            quote!(#krate::foreign::ToSlot::to_slot(&#call #question_mark, vm, 0)?;)
        };
        quote! {
            method_registry.register(
                <Self as #krate::foreign::WrenForeign>::module_name(),
                <Self as #krate::foreign::WrenForeign>::class_name(),
                #is_static,
                #signature,
                #krate::ForeignMethodFn::Plain(|vm| {
                    #read
                    #body
                    Ok(())
                }),
            );
        }
    }
}
