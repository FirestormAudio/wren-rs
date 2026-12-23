//! # wren-macros — Proc macros for ergonomic Wren FFI
//!
//! These macros expose Rust types to Wren as foreign classes. Use them through
//! the `wren` crate, or together with `wren-core`. The code that they generate is
//! safe, and only uses the items in `__private` of that crate.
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
use proc_macro2::{Group, Ident, Span, TokenStream as Tokens, TokenTree};
use proc_macro_crate::{crate_name, FoundCrate};
use quote::{format_ident, quote, quote_spanned, ToTokens};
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
/// - `#[wren_class(no_constructor)]` on the struct: scripts can't create objects.
///   Foreign methods can return them, and Rust can pass them to calls.
/// - `#[wren_allocate]` on the struct: do not implement the `WrenForeign` trait,
///   so that you can.
/// - `#[wren(getter)]` on a field: make the field readable from Wren. This copies
///   it with `Clone`.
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
/// # Parameters and results
///
/// Parameters can be numbers, `bool`, `String`, `&str`, `&[u8]`, `Option`, `Vec`,
/// tuples, `List`, `Map`, `Handle`, `Function`, references to foreign objects,
/// foreign objects that implement `Clone`, and other types that implement
/// `FromWren`. Results are types that implement `IntoWren`, and can borrow from
/// the receiver and from parameters that are references.
///
/// It is an error in Wren if an argument has another type, or is a number that
/// the parameter's type can't hold. The same goes for using an object that is
/// borrowed already, such as `a.swap(a)` for `fn swap(&mut self, other: &mut Self)`.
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

/// The items for generated code of the crate that the calling crate depends on.
fn runtime() -> Result<Tokens> {
    for name in ["wren", "wren-core", "wren-vm"] {
        let ident = match crate_name(name) {
            Ok(FoundCrate::Itself) => format_ident!("{}", name.replace('-', "_")),
            Ok(FoundCrate::Name(name)) => format_ident!("{name}"),
            Err(_) => continue,
        };
        return Ok(quote!(::#ident::__private));
    }
    Err(Error::new(
        Span::call_site(),
        "the Wren macros need `wren`, `wren-core` or `wren-vm` as a dependency",
    ))
}

// ── derive(WrenForeign) ────────────────────────────────────────────────

fn expand_derive(input: &DeriveInput) -> Result<Tokens> {
    let wren = runtime()?;
    let name = &input.ident;

    let Data::Struct(data) = &input.data else {
        return Err(Error::new(
            name.span(),
            "`WrenForeign` can only be derived for structs; implement the trait for other types",
        ));
    };

    let mut class_name = name.to_string();
    let mut module_name = String::from("main");
    let mut no_constructor = false;
    for attr in &input.attrs {
        if attr.path().is_ident("wren_class") {
            attr.parse_nested_meta(|meta| {
                let target = if meta.path.is_ident("name") {
                    &mut class_name
                } else if meta.path.is_ident("module") {
                    &mut module_name
                } else if meta.path.is_ident("no_constructor") {
                    no_constructor = true;
                    return Ok(());
                } else {
                    return Err(meta.error("expected `name`, `module` or `no_constructor`"));
                };
                *target = meta.value()?.parse::<LitStr>()?.value();
                Ok(())
            })?;
        }
    }

    let mut getters = Vec::new();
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
            class.bind_method(false, #wren_name, #wren_name, |call| {
                let value = ::core::clone::Clone::clone(
                    &call.arg::<#wren::Ref<'_, Self>>(0)?.#ident,
                );
                call.returns(value)
            });
        });
    }

    let custom = input
        .attrs
        .iter()
        .any(|attr| attr.path().is_ident("wren_allocate"));
    let host_creates = custom || no_constructor;
    let default_items = if host_creates {
        quote!(NoConstructor)
    } else {
        quote!(DefaultConstructor)
    };
    let default_items = quote! {
        #[allow(unused_imports)]
        use #wren::#default_items as _;
    };
    let check = no_constructor.then(|| {
        let message = format!("`{name}` has a constructor, but is `no_constructor`");
        quote! {
            const _: () = ::core::assert!(
                <#name as #wren::Bind>::CONSTRUCTOR.is_empty(),
                #message
            );
        }
    });
    let custom = custom.then(|| quote!(, wren_allocate));

    Ok(quote! {
        impl #wren::Bind for #name {
            const MODULE: &'static str = #module_name;
            const NAME: &'static str = #class_name;
            const CONSTRUCTOR: &'static str = {
                #default_items
                Self::__WREN_CONSTRUCTOR
            };

            fn construct(call: &#wren::Call<'_>) -> #wren::WrenResult<Self> {
                #default_items
                Self::__wren_construct(call)
            }

            fn bind(class: &mut #wren::Class<'_>) {
                #(#getters)*
                #[allow(unused_imports)]
                use #wren::NoMethods as _;
                Self::__wren_methods(class);
            }
        }

        #check

        #wren::foreign_class!(#name #custom);
    })
}

// ── #[wren_methods] ────────────────────────────────────────────────────

fn expand_methods(item: &ItemImpl) -> Result<Tokens> {
    let wren = runtime()?;
    let self_ty = &item.self_ty;

    let mut constructor = None;
    let mut methods = Vec::new();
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
            constructor = Some(binding.construct(&wren));
        } else {
            methods.push(binding.bind(&wren));
        }
    }

    Ok(quote! {
        #item

        impl #self_ty {
            #constructor

            #[doc(hidden)]
            pub fn __wren_methods(class: &mut #wren::Class<'_>) {
                #(#methods)*
            }
        }

        #wren::foreign_methods!(#self_ty);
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
    /// The parameters that Wren sees.
    params: Vec<(String, &'a Type)>,
    /// All parameters after the receiver.
    all: Vec<&'a Type>,
}

/// Whether a parameter is the VM, and if so, whether it is mutable.
fn vm_parameter(ty: &Type) -> Option<bool> {
    let Type::Reference(reference) = ty else {
        return None;
    };
    let Type::Path(path) = &*reference.elem else {
        return None;
    };
    (path.path.segments.last()?.ident == "Vm").then_some(reference.mutability.is_some())
}

/// The same tokens, but errors point to `span`.
fn at(tokens: &Tokens, span: Span) -> Tokens {
    let tokens = tokens.clone().into_iter();
    tokens
        .map(|mut token| {
            token.set_span(span);
            token
        })
        .collect()
}

/// Whether a Rust parameter can have the same name in Wren.
fn is_wren_parameter(name: &str) -> bool {
    // The other keywords of Wren are also those of Rust, which start with `r#`.
    const KEYWORDS: [&str; 8] = [
        "class",
        "construct",
        "foreign",
        "import",
        "is",
        "null",
        "this",
        "var",
    ];
    // `_` alone would be a pattern, but `_name` is a field.
    !name.starts_with('_') && !name.starts_with("r#") && !KEYWORDS.contains(&name)
}

/// Whether the type is `str`.
fn is_str(ty: &Type) -> bool {
    matches!(ty, Type::Path(path) if path.path.is_ident("str"))
}

/// The type with `'_` for each lifetime, as those of the method have no name in
/// the generated code.
fn without_lifetimes(ty: &Type) -> Tokens {
    fn replace(tokens: Tokens) -> Tokens {
        let mut after_quote = false;
        tokens
            .into_iter()
            .map(|token| {
                let is_name = std::mem::replace(
                    &mut after_quote,
                    matches!(&token, TokenTree::Punct(punct) if punct.as_char() == '\''),
                );
                match token {
                    TokenTree::Ident(name) if is_name => Ident::new("_", name.span()).into(),
                    TokenTree::Group(group) => {
                        Group::new(group.delimiter(), replace(group.stream())).into()
                    }
                    token => token,
                }
            })
            .collect()
    }
    replace(ty.to_token_stream())
}

/// Whether a result of this type can borrow from the receiver or an argument.
fn borrows(ty: &Type) -> bool {
    fn any(tokens: Tokens) -> bool {
        tokens.into_iter().any(|token| match token {
            TokenTree::Punct(punct) => matches!(punct.as_char(), '&' | '\''),
            TokenTree::Group(group) => any(group.stream()),
            TokenTree::Ident(_) | TokenTree::Literal(_) => false,
        })
    }
    any(ty.to_token_stream())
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

        let typed = || {
            sig.inputs.iter().filter_map(|arg| match arg {
                FnArg::Receiver(_) => None,
                FnArg::Typed(param) => Some(param),
            })
        };
        let all: Vec<_> = typed().map(|param| &*param.ty).collect();
        if let (Kind::Constructor, Some(vm)) = (
            kind,
            all.iter().find(|param| vm_parameter(param) == Some(true)),
        ) {
            return Err(Error::new(
                vm.span(),
                "a constructor can't call Wren; use `&Vm`",
            ));
        }
        let params: Vec<_> = typed()
            .filter(|param| vm_parameter(&param.ty).is_none())
            .enumerate()
            .map(|(index, param)| {
                let name = match &*param.pat {
                    Pat::Ident(pat) => Some(pat.ident.to_string()),
                    _ => None,
                };
                let name = name.filter(|name| is_wren_parameter(name));
                (name.unwrap_or_else(|| format!("arg{index}")), &*param.ty)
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
            all,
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

    /// Code that reads the arguments, and what to pass to the method.
    ///
    /// With `independent`, no argument borrows from `call`.
    fn arguments(&self, wren: &Tokens, independent: bool) -> (Tokens, Vec<Tokens>) {
        let (mut read, mut pass) = (Tokens::new(), Vec::new());
        let mut index = 0usize;
        for ty in &self.all {
            if let Some(mutable) = vm_parameter(ty) {
                pass.push(if mutable {
                    quote!(call.vm())
                } else {
                    let wren = at(wren, ty.span());
                    quote_spanned!(ty.span()=> #wren::vm_argument!(call))
                });
                continue;
            }
            index += 1;
            let name = format_ident!("arg{index}");
            let (code, value) = match ty {
                Type::Reference(reference) => {
                    let mutable = reference.mutability.is_some();
                    let referent = without_lifetimes(&reference.elem);
                    match &*reference.elem {
                        elem if is_str(elem) && independent => (
                            quote!(let #name = call.arg::<#wren::String>(#index)?;),
                            quote!(&*#name),
                        ),
                        Type::Slice(_) if independent => {
                            (quote!(let #name = call.bytes(#index)?;), quote!(&*#name))
                        }
                        Type::Slice(_) => (
                            quote!(let #name = call.arg::<&#referent>(#index)?;),
                            quote!(#name),
                        ),
                        elem if is_str(elem) => (
                            quote!(let #name = call.arg::<&#referent>(#index)?;),
                            quote!(#name),
                        ),
                        _ => {
                            let (read, borrow) =
                                object(wren, &name, &referent, index, mutable, independent);
                            (
                                quote!(#read #borrow),
                                if mutable {
                                    quote!(&mut *#name)
                                } else {
                                    quote!(&*#name)
                                },
                            )
                        }
                    }
                }
                _ => {
                    let ty = without_lifetimes(ty);
                    (quote!(let #name = call.arg::<#ty>(#index)?;), quote!(#name))
                }
            };
            read.extend(code);
            pass.push(value);
        }
        (read, pass)
    }

    /// The items that `Bind` prefers over those for a class without constructor.
    fn construct(&self, wren: &Tokens) -> Tokens {
        let method = &self.method.sig.ident;
        let declaration = self.declaration();
        let (read, args) = self.arguments(wren, false);
        quote! {
            #[doc(hidden)]
            const __WREN_CONSTRUCTOR: &'static str = #declaration;

            #[doc(hidden)]
            fn __wren_construct(call: &#wren::Call<'_>) -> #wren::WrenResult<Self> {
                #read
                #wren::Constructed::<Self>::constructed(Self::#method(#(#args),*))
            }
        }
    }

    /// Code that adds the method to `class`.
    fn bind(&self, wren: &Tokens) -> Tokens {
        let method = &self.method.sig.ident;
        let is_static = self.is_static();
        let signature = self.with_params(&vec!["_"; self.params.len()].join(","));
        let declaration = self.with_params(
            &self
                .params
                .iter()
                .map(|(name, _)| name.as_str())
                .collect::<Vec<_>>()
                .join(", "),
        );
        let mutable_vm = self.all.iter().find(|ty| vm_parameter(ty) == Some(true));
        let result_borrows = matches!(
            &self.method.sig.output,
            ReturnType::Type(_, ty) if borrows(ty)
        );
        let independent = mutable_vm.is_some() || result_borrows;

        // The receiver is last, so that `a.add(a)` can copy the argument first.
        let (mut read, args) = self.arguments(wren, independent);
        let call = if is_static {
            quote!(Self::#method(#(#args),*))
        } else {
            let mutable = self.method.sig.receiver().is_some_and(|receiver| {
                matches!(&*receiver.ty, Type::Reference(this) if this.mutability.is_some())
            });
            let this = format_ident!("this");
            let (get, borrow) = object(wren, &this, &quote!(Self), 0, mutable, independent);
            read.extend(quote!(#get #borrow));
            if mutable {
                quote!({ let this: &mut Self = &mut this; this.#method(#(#args),*) })
            } else {
                quote!({ let this: &Self = &this; this.#method(#(#args),*) })
            }
        };
        let returns = if matches!(self.method.sig.output, ReturnType::Default) {
            quote!({
                let () = result;
                call.returns_this()
            })
        } else {
            quote!(call.returns(result))
        };
        let body = if independent {
            quote!({ #read let result = #call; #returns })
        } else {
            quote!({ let result = { #read #call }; #returns })
        };
        match mutable_vm {
            Some(vm) => {
                let wren = at(wren, vm.span());
                quote_spanned! {vm.span()=>
                    #wren::vm_method!(class, #is_static, #signature, #declaration, |mut call| #body);
                }
            }
            None => quote! {
                class.bind_method(#is_static, #signature, #declaration, |call| #body);
            },
        }
    }
}

/// Code that gets the object with the number `index`, and that borrows it, both
/// as `name`.
fn object(
    wren: &Tokens,
    name: &Ident,
    ty: &Tokens,
    index: usize,
    mutable: bool,
    independent: bool,
) -> (Tokens, Tokens) {
    match (independent, mutable) {
        (false, false) => (
            Tokens::new(),
            quote!(let #name = call.arg::<#wren::Ref<'_, #ty>>(#index)?;),
        ),
        (false, true) => (
            Tokens::new(),
            quote!(let mut #name = call.arg::<#wren::RefMut<'_, #ty>>(#index)?;),
        ),
        (true, false) => (
            quote!(let #name = call.shared::<#ty>(#index)?;),
            quote!(let #name = #name.borrow()?;),
        ),
        (true, true) => (
            quote!(let #name = call.shared::<#ty>(#index)?;),
            quote!(let mut #name = #name.borrow_mut()?;),
        ),
    }
}
