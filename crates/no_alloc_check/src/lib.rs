//! The `#[no_alloc]` marker attribute for
//! [`cargo-no-alloc`](https://crates.io/crates/cargo-no-alloc).
//!
//! `#[no_alloc]` marks a function or concrete method for `cargo no-alloc` to
//! check: the checker verifies that the marked instance cannot reach the
//! global allocator. On a normal build the attribute evaluates away: it needs
//! no nightly features and has no codegen impact.
//!
//! ```rust,ignore
//! #[no_alloc_check::no_alloc]
//! fn process(sample: f32) -> f32 {
//!     sample * 0.5
//! }
//! ```
//!
//! Add this lint configuration to the crate using the attribute:
//!
//! ```toml
//! [lints.rust]
//! unexpected_cfgs = { level = "warn", check-cfg = ['cfg(no_alloc_check)'] }
//! ```
//!
//! Then run `cargo no-alloc -- build`. The attribute takes no arguments and
//! rejects async functions, trait methods without a body, non-function
//! items, and a second marker on the same item. See the [README](https://github.com/DarkWanderer/no_alloc#readme)
//! for installation and
//! [usage](https://github.com/DarkWanderer/no_alloc/blob/main/docs/reference/usage.md)
//! for the full command line.

use proc_macro::TokenStream;
use quote::quote;
use syn::{ImplItemFn, ItemFn, TraitItemFn};

#[proc_macro_attribute]
pub fn no_alloc(args: TokenStream, item: TokenStream) -> TokenStream {
    if !args.is_empty() {
        let args = proc_macro2::TokenStream::from(args);
        return syn::Error::new_spanned(args, "#[no_alloc] takes no arguments")
            .to_compile_error()
            .into();
    }

    let tokens = proc_macro2::TokenStream::from(item);
    let (is_async, is_trait_declaration, duplicate) =
        if let Ok(function) = syn::parse2::<ItemFn>(tokens.clone()) {
            (
                function.sig.asyncness.is_some(),
                false,
                duplicate_marker(&function.attrs),
            )
        } else if let Ok(function) = syn::parse2::<ImplItemFn>(tokens.clone()) {
            (
                function.sig.asyncness.is_some(),
                false,
                duplicate_marker(&function.attrs),
            )
        } else if let Ok(function) = syn::parse2::<TraitItemFn>(tokens.clone()) {
            (
                function.sig.asyncness.is_some(),
                function.default.is_none(),
                duplicate_marker(&function.attrs),
            )
        } else {
            return syn::Error::new_spanned(
                tokens,
                "#[no_alloc] can only be applied to functions and methods",
            )
            .to_compile_error()
            .into();
        };

    if let Some(attr) = duplicate {
        return syn::Error::new_spanned(
            attr,
            "#[no_alloc] is applied more than once to this item; remove the duplicate",
        )
        .to_compile_error()
        .into();
    }
    if is_async {
        return syn::Error::new_spanned(tokens, "#[no_alloc] does not yet support async functions")
            .to_compile_error()
            .into();
    }
    if is_trait_declaration {
        return syn::Error::new_spanned(
            tokens,
            "#[no_alloc] cannot be applied to a trait method without a body",
        )
        .to_compile_error()
        .into();
    }

    quote! {
        #[cfg_attr(no_alloc_check, no_alloc_tool::root, rustc_no_mir_inline)]
        #tokens
    }
    .into()
}

/// Another marker among the attributes this expansion did not consume.
/// Outer attribute macros expand first, so the outer marker sees an inner
/// one still unexpanded, under the spellings matched by path; a renamed
/// import is invisible to it. The inner marker then sees what the outer one
/// left: under the checker its `cfg_attr` has already become
/// `no_alloc_tool::root` (on a stable build it vanished, which is why the
/// path match is needed at all). Without this, the checker build fails on a
/// duplicated `rustc_no_mir_inline` in terms the user never wrote.
fn duplicate_marker(attrs: &[syn::Attribute]) -> Option<syn::Attribute> {
    attrs
        .iter()
        .find(|attr| {
            let owned: Vec<String> = attr
                .path()
                .segments
                .iter()
                .map(|segment| segment.ident.to_string())
                .collect();
            let path: Vec<&str> = owned.iter().map(String::as_str).collect();
            matches!(
                path.as_slice(),
                ["no_alloc"] | ["no_alloc_check", "no_alloc"] | ["no_alloc_tool", "root"]
            )
        })
        .cloned()
}
