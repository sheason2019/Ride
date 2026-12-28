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
    let cache_dir = ride_asyncapi_bundle::default_oci_cache_dir();
    let bundled = match ride_asyncapi_bundle::bundle_manifest_file(&full_path, cache_dir.as_deref())
    {
        Ok(b) => b,
        Err(err) => {
            let msg = format!(
                "ride_contract::generate! failed to bundle `{}`: {err}",
                full_path.display()
            );
            return quote::quote!(compile_error!(#msg);).into();
        }
    };
    let include_paths: Vec<String> = bundled
        .local_files_read
        .iter()
        .chain(bundled.cache_files_read.iter())
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    match codegen::generate_module_contract(&bundled.json, &include_paths) {
        Ok(tokens) => tokens.into(),
        Err(err) => {
            let msg = format!("ride_contract::generate! invalid `{rel_path}`: {err}");
            quote::quote!(compile_error!(#msg);).into()
        }
    }
}
