//! Compile-time AsyncAPI 3.0 contract generator for Ride WASM modules.
//!
//! Reads the calling crate's `module.json` (or an explicit relative path) and
//! emits strongly-typed `serde` Rust DTOs for `asyncapi.components.schemas`
//! plus `pub mod channels` constants / template formatters.

mod codegen;

use std::path::PathBuf;

use proc_macro::TokenStream;
use syn::LitStr;

#[proc_macro]
pub fn generate(input: TokenStream) -> TokenStream {
    let rel_path = if input.is_empty() {
        "module.json".to_string()
    } else {
        match syn::parse::<LitStr>(input) {
            Ok(lit) => lit.value(),
            Err(err) => return err.to_compile_error().into(),
        }
    };
    let manifest_dir = match std::env::var("CARGO_MANIFEST_DIR") {
        Ok(dir) => PathBuf::from(dir),
        Err(err) => {
            let msg = format!("CARGO_MANIFEST_DIR not set: {err}");
            return quote::quote!(compile_error!(#msg);).into();
        }
    };
    let full_path = manifest_dir.join(&rel_path);
    let raw = match std::fs::read_to_string(&full_path) {
        Ok(text) => text,
        Err(err) => {
            let msg = format!(
                "ride_contract::generate! failed to read `{}`: {err}",
                full_path.display()
            );
            return quote::quote!(compile_error!(#msg);).into();
        }
    };
    let path_str = full_path.to_string_lossy().into_owned();
    match codegen::generate_module_contract(&raw, Some(&path_str)) {
        Ok(tokens) => tokens.into(),
        Err(err) => {
            let msg = format!("ride_contract::generate! invalid `{rel_path}`: {err}");
            quote::quote!(compile_error!(#msg);).into()
        }
    }
}
