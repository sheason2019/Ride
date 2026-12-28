//! Pure code generation engine turning a `module.json` AsyncAPI 3.0 block
//! into `serde`-annotated Rust DTOs and typed channel constants/helpers.

use std::collections::BTreeSet;

use proc_macro2::{Ident, Span, TokenStream};
use quote::{format_ident, quote};
use serde_json::{Map, Value};

pub(crate) fn generate_module_contract(
    manifest_json: &str,
    include_paths: &[String],
) -> Result<TokenStream, String> {
    let root: Value = serde_json::from_str(manifest_json).map_err(|err| err.to_string())?;
    let asyncapi = root
        .get("asyncapi")
        .and_then(Value::as_object)
        .ok_or_else(|| "missing `asyncapi` object in module manifest".to_string())?;

    let mut out = TokenStream::new();
    for path in include_paths {
        out.extend(quote! {
            const _: &str = include_str!(#path);
        });
    }

    if let Some(channels) = asyncapi.get("channels").and_then(Value::as_object) {
        let ch_mod = generate_channels_module(channels)?;
        out.extend(ch_mod);
    }

    if let Some(schemas) = asyncapi
        .get("components")
        .and_then(Value::as_object)
        .and_then(|c| c.get("schemas"))
        .and_then(Value::as_object)
    {
        for (name, schema) in schemas {
            let item = generate_named_schema(name, schema)?;
            out.extend(item);
        }
    }

    Ok(out)
}

fn validate_channel_address(key: &str, address: &str) -> Result<(), String> {
    if address.is_empty()
        || address.contains('#')
        || address.starts_with('/')
        || address.ends_with('/')
    {
        return Err(format!("channel `{key}` has invalid address `{address}`"));
    }
    for seg in address.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(format!(
                "channel `{key}` has invalid segment `{seg}` in `{address}`"
            ));
        }
        if seg.contains("**") && seg != "**" {
            return Err(format!(
                "channel `{key}` combines `**` with text in `{address}`"
            ));
        }
    }
    Ok(())
}

fn generate_channels_module(channels: &Map<String, Value>) -> Result<TokenStream, String> {
    let mut items = TokenStream::new();
    for (key, channel) in channels {
        let Some(address) = channel.get("address").and_then(Value::as_str) else {
            return Err(format!("channel `{key}` missing string `address`"));
        };
        validate_channel_address(key, address)?;
        let params = extract_template_params(address);
        let const_base = to_screaming_snake(key);
        if params.is_empty() {
            let ident = format_ident!("{}", const_base);
            items.extend(quote! {
                pub const #ident: &str = #address;
            });
        } else {
            let pattern = address_to_pattern(address);
            let pat_ident = format_ident!("{}_PATTERN", const_base);
            let fn_ident = make_safe_ident(&to_snake_case(key));
            let fmt_str = address_to_format_str(address);
            let fn_params: Vec<TokenStream> = params
                .iter()
                .map(|p| {
                    let p_ident = make_safe_ident(&to_snake_case(p));
                    quote!(#p_ident: &str)
                })
                .collect();
            let asserts: Vec<TokenStream> = params
                .iter()
                .map(|p| {
                    let p_ident = make_safe_ident(&to_snake_case(p));
                    quote!(debug_assert!(!#p_ident.is_empty() && !#p_ident.contains('/') && !#p_ident.contains('*'), "invalid channel segment param");)
                })
                .collect();
            let fmt_args: Vec<Ident> = params
                .iter()
                .map(|p| make_safe_ident(&to_snake_case(p)))
                .collect();
            items.extend(quote! {
                pub const #pat_ident: &str = #pattern;
                pub fn #fn_ident(#(#fn_params),*) -> String {
                    #(#asserts)*
                    format!(#fmt_str, #(#fmt_args),*)
                }
            });
        }
    }
    Ok(quote! {
        pub mod channels {
            #items
        }
    })
}

fn extract_template_params(address: &str) -> Vec<String> {
    let mut params = Vec::new();
    for seg in address.split('/') {
        if let Some(inner) = seg.strip_prefix('{').and_then(|s| s.strip_suffix('}'))
            && !inner.is_empty()
        {
            params.push(inner.to_string());
        }
    }
    params
}

fn address_to_pattern(address: &str) -> String {
    address
        .split('/')
        .map(|seg| {
            if seg.starts_with('{') && seg.ends_with('}') && seg.len() > 2 {
                "*"
            } else {
                seg
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn address_to_format_str(address: &str) -> String {
    address
        .split('/')
        .map(|seg| {
            if seg.starts_with('{') && seg.ends_with('}') && seg.len() > 2 {
                "{}"
            } else {
                seg
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn generate_named_schema(name: &str, schema: &Value) -> Result<TokenStream, String> {
    let ident = format_ident!("{}", to_pascal_case(name));
    let Some(obj) = schema.as_object() else {
        return Err(format!("schema `{name}` must be a JSON object"));
    };

    let x_open = obj.get("x-open").and_then(Value::as_bool).unwrap_or(false);
    if let Some(variants) = obj.get("enum").and_then(Value::as_array) {
        return generate_string_enum(&ident, name, variants, x_open);
    }
    if let Some(one_of) = obj.get("oneOf").and_then(Value::as_array) {
        return generate_one_of_enum(&ident, name, one_of, x_open);
    }
    if is_object_with_properties(obj) {
        return generate_struct(&ident, name, obj);
    }

    let ty = schema_to_type(obj, name, false)?;
    Ok(quote! {
        pub type #ident = #ty;
    })
}

fn is_object_with_properties(obj: &Map<String, Value>) -> bool {
    obj.get("properties").is_some_and(Value::is_object)
        || (obj.get("type").and_then(Value::as_str) == Some("object")
            && !obj.contains_key("additionalProperties"))
}

fn generate_string_enum(
    ident: &Ident,
    schema_name: &str,
    variants: &[Value],
    x_open: bool,
) -> Result<TokenStream, String> {
    let mut arms = Vec::with_capacity(variants.len() + usize::from(x_open));
    let mut used = BTreeSet::new();
    for v in variants {
        let Some(s) = v.as_str() else {
            return Err(format!(
                "schema `{schema_name}` enum entry must be a string"
            ));
        };
        let mut var_name = to_pascal_case(s);
        if var_name.is_empty() || var_name.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            var_name = format!("V{var_name}");
        }
        if !used.insert(var_name.clone()) {
            return Err(format!(
                "schema `{schema_name}` has colliding enum variant name `{var_name}`"
            ));
        }
        let var_ident = format_ident!("{var_name}");
        arms.push(quote! {
            #[serde(rename = #s)]
            #var_ident
        });
    }
    if x_open && !used.contains("Unknown") {
        arms.push(quote! {
            #[serde(other)]
            Unknown
        });
    }
    Ok(quote! {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
        pub enum #ident {
            #(#arms,)*
        }
    })
}

fn generate_struct(
    ident: &Ident,
    schema_name: &str,
    obj: &Map<String, Value>,
) -> Result<TokenStream, String> {
    let required: BTreeSet<&str> = obj
        .get("required")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let props = obj
        .get("properties")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    let mut fields = Vec::with_capacity(props.len());
    for (prop_name, prop_schema) in &props {
        let field_ident = make_safe_ident(&to_snake_case(prop_name));
        let prop_obj = prop_schema
            .as_object()
            .ok_or_else(|| format!("schema `{schema_name}.{prop_name}` must be a JSON object"))?;
        let is_req = required.contains(prop_name.as_str());
        let nullable = schema_is_nullable(prop_obj);
        let skip_none = prop_obj
            .get("x-skip-none")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let mut attrs = Vec::new();
        if field_ident.to_string().trim_start_matches("r#") != prop_name {
            attrs.push(quote!(#[serde(rename = #prop_name)]));
        }

        let field_ty = if is_req && !nullable {
            schema_to_type(prop_obj, schema_name, true)?
        } else if !is_req && !nullable && is_collection_schema(prop_obj) {
            attrs.push(quote!(#[serde(default)]));
            schema_to_type(prop_obj, schema_name, true)?
        } else {
            if !is_req {
                attrs.push(quote!(#[serde(default)]));
            }
            if skip_none {
                attrs.push(quote!(#[serde(skip_serializing_if = "Option::is_none")]));
            }
            let inner = schema_to_non_null_type(prop_obj, schema_name, true)?;
            quote!(Option<#inner>)
        };

        fields.push(quote! {
            #(#attrs)*
            pub #field_ident: #field_ty
        });
    }

    fn field_type_kind(v: &Value) -> Option<&str> {
        let po = v.as_object()?;
        let t = po.get("type")?;
        t.as_str().or_else(|| {
            t.as_array()
                .and_then(|arr| arr.iter().filter_map(Value::as_str).find(|s| *s != "null"))
        })
    }
    let all_copy = obj.get("x-copy").and_then(Value::as_bool).unwrap_or(false)
        || props
            .values()
            .all(|v| matches!(field_type_kind(v), Some("boolean" | "integer" | "number")));
    let all_eq = all_copy
        && props
            .values()
            .all(|v| matches!(field_type_kind(v), Some("boolean" | "integer")));
    let derive_default = all_eq && required.is_empty();
    let derives = match (all_copy, all_eq, derive_default) {
        (true, true, true) => {
            quote!(#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)])
        }
        (true, true, false) => {
            quote!(#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)])
        }
        (true, false, _) => {
            quote!(#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)])
        }
        _ => quote!(#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]),
    };

    Ok(quote! {
        #derives
        pub struct #ident {
            #(#fields,)*
        }
    })
}

fn generate_one_of_enum(
    ident: &Ident,
    schema_name: &str,
    one_of: &[Value],
    x_open: bool,
) -> Result<TokenStream, String> {
    if one_of.is_empty() {
        return Err(format!("schema `{schema_name}` oneOf cannot be empty"));
    }
    if let Some(tag_key) = detect_internal_tag(one_of) {
        return generate_internally_tagged_enum(ident, schema_name, &tag_key, one_of, x_open);
    }
    generate_externally_tagged_enum(ident, schema_name, one_of, x_open)
}

fn detect_internal_tag(one_of: &[Value]) -> Option<String> {
    let mut candidate_keys: Option<BTreeSet<String>> = None;
    for branch in one_of {
        let obj = branch.as_object()?;
        if obj.get("type").and_then(Value::as_str) != Some("object") {
            return None;
        }
        let props = obj.get("properties")?.as_object()?;
        let req: BTreeSet<&str> = obj
            .get("required")?
            .as_array()?
            .iter()
            .filter_map(Value::as_str)
            .collect();
        let const_keys: BTreeSet<String> = props
            .iter()
            .filter(|(k, v)| {
                req.contains(k.as_str())
                    && v.as_object()
                        .and_then(|o| o.get("const"))
                        .and_then(Value::as_str)
                        .is_some()
            })
            .map(|(k, _)| k.clone())
            .collect();
        candidate_keys = Some(match candidate_keys {
            None => const_keys,
            Some(prev) => prev.intersection(&const_keys).cloned().collect(),
        });
    }
    let keys = candidate_keys?;
    if keys.contains("op") {
        return Some("op".to_string());
    }
    if keys.contains("type") {
        return Some("type".to_string());
    }
    if keys.contains("kind") {
        return Some("kind".to_string());
    }
    keys.into_iter().next()
}

fn generate_internally_tagged_enum(
    ident: &Ident,
    schema_name: &str,
    tag_key: &str,
    one_of: &[Value],
    x_open: bool,
) -> Result<TokenStream, String> {
    let mut variants = Vec::with_capacity(one_of.len() + usize::from(x_open));
    let mut has_unknown = false;
    for branch in one_of {
        let obj = branch
            .as_object()
            .ok_or_else(|| format!("schema `{schema_name}` oneOf branch must be object"))?;
        let props = obj
            .get("properties")
            .and_then(Value::as_object)
            .ok_or_else(|| format!("schema `{schema_name}` branch missing properties"))?;
        let tag_val = props
            .get(tag_key)
            .and_then(Value::as_object)
            .and_then(|o| o.get("const"))
            .and_then(Value::as_str)
            .ok_or_else(|| format!("schema `{schema_name}` branch missing const `{tag_key}`"))?;
        let var_name = to_pascal_case(tag_val);
        if var_name == "Unknown" {
            has_unknown = true;
        }
        let var_ident = format_ident!("{var_name}");
        let req: BTreeSet<&str> = obj
            .get("required")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();

        let mut fields = Vec::new();
        for (prop_name, prop_schema) in props {
            if prop_name == tag_key {
                continue;
            }
            let prop_obj = prop_schema
                .as_object()
                .ok_or_else(|| format!("schema `{schema_name}.{prop_name}` must be an object"))?;
            let f_ident = make_safe_ident(&to_snake_case(prop_name));
            let is_req = req.contains(prop_name.as_str());
            let nullable = schema_is_nullable(prop_obj);
            let mut attrs = Vec::new();
            if f_ident.to_string().trim_start_matches("r#") != prop_name {
                attrs.push(quote!(#[serde(rename = #prop_name)]));
            }
            let f_ty = if is_req && !nullable {
                schema_to_type(prop_obj, schema_name, true)?
            } else if !is_req && !nullable && is_collection_schema(prop_obj) {
                attrs.push(quote!(#[serde(default)]));
                schema_to_type(prop_obj, schema_name, true)?
            } else {
                if !is_req {
                    attrs.push(quote!(#[serde(default)]));
                }
                let inner = schema_to_non_null_type(prop_obj, schema_name, true)?;
                quote!(Option<#inner>)
            };
            fields.push(quote! {
                #(#attrs)*
                #f_ident: #f_ty
            });
        }
        if fields.is_empty() {
            variants.push(quote! {
                #[serde(rename = #tag_val)]
                #var_ident
            });
        } else {
            variants.push(quote! {
                #[serde(rename = #tag_val)]
                #var_ident {
                    #(#fields,)*
                }
            });
        }
    }
    if x_open && !has_unknown {
        variants.push(quote! {
            #[serde(other)]
            Unknown
        });
    }
    Ok(quote! {
        #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
        #[serde(tag = #tag_key)]
        pub enum #ident {
            #(#variants,)*
        }
    })
}

fn generate_externally_tagged_enum(
    ident: &Ident,
    schema_name: &str,
    one_of: &[Value],
    x_open: bool,
) -> Result<TokenStream, String> {
    let mut variants = Vec::with_capacity(one_of.len() + usize::from(x_open));
    let mut has_unknown = false;
    for branch in one_of {
        let obj = branch
            .as_object()
            .ok_or_else(|| format!("schema `{schema_name}` oneOf branch must be object"))?;
        if let Some(tag_val) = obj.get("const").and_then(Value::as_str) {
            let var_name = to_pascal_case(tag_val);
            if var_name == "Unknown" {
                has_unknown = true;
            }
            let var_ident = format_ident!("{var_name}");
            variants.push(quote! {
                #[serde(rename = #tag_val)]
                #var_ident
            });
            continue;
        }
        let props = obj
            .get("properties")
            .and_then(Value::as_object)
            .filter(|p| p.len() == 1)
            .ok_or_else(|| {
                format!(
                    "schema `{schema_name}` externally tagged oneOf branch must have `const` or single-property object"
                )
            })?;
        let (tag_val, payload_schema) = props.iter().next().expect("len == 1");
        let payload_obj = payload_schema
            .as_object()
            .ok_or_else(|| format!("schema `{schema_name}.{tag_val}` must be object"))?;
        let var_name = to_pascal_case(tag_val);
        if var_name == "Unknown" {
            has_unknown = true;
        }
        let var_ident = format_ident!("{var_name}");
        let payload_ty = schema_to_type(payload_obj, schema_name, true)?;
        variants.push(quote! {
            #[serde(rename = #tag_val)]
            #var_ident(#payload_ty)
        });
    }
    if x_open && !has_unknown {
        variants.push(quote! {
            #[serde(untagged)]
            Unknown(serde_json::Value)
        });
    }
    Ok(quote! {
        #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
        pub enum #ident {
            #(#variants,)*
        }
    })
}

fn schema_is_nullable(obj: &Map<String, Value>) -> bool {
    if let Some(arr) = obj.get("type").and_then(Value::as_array) {
        return arr.iter().any(|t| t.as_str() == Some("null"));
    }
    if let Some(any_of) = obj.get("anyOf").and_then(Value::as_array) {
        return any_of.iter().any(|v| {
            v.as_object()
                .and_then(|o| o.get("type"))
                .and_then(Value::as_str)
                == Some("null")
        });
    }
    false
}

fn is_collection_schema(obj: &Map<String, Value>) -> bool {
    match obj.get("type").and_then(Value::as_str) {
        Some("array") => true,
        Some("object") => {
            obj.contains_key("additionalProperties") && !obj.contains_key("properties")
        }
        _ => false,
    }
}

fn schema_to_type(
    obj: &Map<String, Value>,
    owner_name: &str,
    box_self_ref: bool,
) -> Result<TokenStream, String> {
    if schema_is_nullable(obj) {
        let inner = schema_to_non_null_type(obj, owner_name, box_self_ref)?;
        return Ok(quote!(Option<#inner>));
    }
    schema_to_non_null_type(obj, owner_name, box_self_ref)
}

fn schema_to_non_null_type(
    obj: &Map<String, Value>,
    owner_name: &str,
    box_self_ref: bool,
) -> Result<TokenStream, String> {
    if let Some(ref_str) = obj.get("$ref").and_then(Value::as_str) {
        let target = ref_str
            .strip_prefix("#/components/schemas/")
            .ok_or_else(|| format!("unsupported $ref `{ref_str}` in schema `{owner_name}`"))?;
        let ident = format_ident!("{}", to_pascal_case(target));
        return if box_self_ref && target == owner_name {
            Ok(quote!(Box<#ident>))
        } else {
            Ok(quote!(#ident))
        };
    }
    if let Some(any_of) = obj.get("anyOf").and_then(Value::as_array) {
        let non_null: Vec<&Map<String, Value>> = any_of
            .iter()
            .filter_map(Value::as_object)
            .filter(|o| o.get("type").and_then(Value::as_str) != Some("null"))
            .collect();
        if non_null.len() == 1 {
            return schema_to_non_null_type(non_null[0], owner_name, box_self_ref);
        }
    }
    let ty_str = obj.get("type").and_then(|t| {
        t.as_str().or_else(|| {
            t.as_array()
                .and_then(|arr| arr.iter().filter_map(Value::as_str).find(|s| *s != "null"))
        })
    });
    match ty_str {
        Some("string") => Ok(quote!(String)),
        Some("boolean") => Ok(quote!(bool)),
        Some("number") => Ok(quote!(f64)),
        Some("integer") => Ok(match obj.get("format").and_then(Value::as_str) {
            Some("uint16") => quote!(u16),
            Some("uint32") => quote!(u32),
            Some("uint64") => quote!(u64),
            Some("int32") => quote!(i32),
            Some("usize") => quote!(usize),
            _ => quote!(i64),
        }),
        Some("array") => {
            let item_obj = obj
                .get("items")
                .and_then(Value::as_object)
                .ok_or_else(|| format!("array schema in `{owner_name}` missing `items`"))?;
            let item_ty = schema_to_type(item_obj, owner_name, false)?;
            Ok(quote!(Vec<#item_ty>))
        }
        Some("object") => {
            if let Some(addl) = obj.get("additionalProperties").and_then(Value::as_object) {
                let val_ty = schema_to_type(addl, owner_name, false)?;
                Ok(quote!(std::collections::BTreeMap<String, #val_ty>))
            } else {
                Ok(quote!(serde_json::Value))
            }
        }
        None => Ok(quote!(serde_json::Value)),
        Some(other) => Err(format!(
            "unsupported schema type `{other}` in `{owner_name}`"
        )),
    }
}

fn to_snake_case(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 4);
    let chars: Vec<char> = raw.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if c == '-' || c == '/' || c == '.' || c == ':' {
            if !out.ends_with('_') && !out.is_empty() {
                out.push('_');
            }
            continue;
        }
        if c.is_ascii_uppercase() {
            let prev_lower_or_digit =
                i > 0 && (chars[i - 1].is_ascii_lowercase() || chars[i - 1].is_ascii_digit());
            let next_lower = chars.get(i + 1).is_some_and(char::is_ascii_lowercase);
            let prev_upper = i > 0 && chars[i - 1].is_ascii_uppercase();
            if (prev_lower_or_digit || (prev_upper && next_lower)) && !out.ends_with('_') {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

fn to_screaming_snake(raw: &str) -> String {
    to_snake_case(raw).to_ascii_uppercase()
}

fn to_pascal_case(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut upper_next = true;
    for c in raw.chars() {
        if !c.is_ascii_alphanumeric() {
            upper_next = true;
            continue;
        }
        if upper_next {
            out.push(c.to_ascii_uppercase());
            upper_next = false;
        } else {
            out.push(c);
        }
    }
    out
}

fn make_safe_ident(snake: &str) -> Ident {
    match snake {
        "type" | "match" | "mod" | "fn" | "ref" | "move" | "loop" | "in" | "as" | "use" | "pub"
        | "let" | "mut" | "impl" | "enum" | "struct" | "trait" | "where" | "async" | "await"
        | "dyn" | "return" | "break" | "continue" | "else" | "if" | "while" | "for" | "extern"
        | "const" | "static" | "unsafe" | "super" | "self" | "Self" | "crate" => {
            Ident::new_raw(snake, Span::call_site())
        }
        _ => Ident::new(snake, Span::call_site()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_channels_structs_enums_maps_and_one_of_variants() {
        let raw = r##"{
            "id": "local/demo",
            "version": "0.1.0",
            "protocol": "0.1.2",
            "asyncapi": {
                "asyncapi": "3.0.0",
                "info": { "title": "demo", "version": "0.1.0" },
                "channels": {
                    "api": { "address": "demo/api" },
                    "agentLive": { "address": "demo/events/live/{agentId}" }
                },
                "components": {
                    "schemas": {
                        "Role": { "type": "string", "enum": ["user", "tool-result", "assistant"] },
                        "Headers": {
                            "type": "object",
                            "additionalProperties": { "type": "string" }
                        },
                        "Message": {
                            "type": "object",
                            "required": ["id", "role"],
                            "properties": {
                                "id": { "type": "string" },
                                "role": { "$ref": "#/components/schemas/Role" },
                                "count": { "type": "integer", "format": "uint32" },
                                "tags": { "type": "array", "items": { "type": "string" } },
                                "meta": { "type": ["string", "null"], "x-skip-none": true },
                                "type": { "type": "string" }
                            }
                        },
                        "Command": {
                            "oneOf": [
                                { "const": "Reset" },
                                {
                                    "type": "object",
                                    "required": ["Increment"],
                                    "additionalProperties": false,
                                    "properties": {
                                        "Increment": { "type": "integer", "format": "int32" }
                                    }
                                },
                                {
                                    "type": "object",
                                    "required": ["Nested"],
                                    "additionalProperties": false,
                                    "properties": {
                                        "Nested": { "$ref": "#/components/schemas/Command" }
                                    }
                                }
                            ]
                        },
                        "RpcOp": {
                            "oneOf": [
                                {
                                    "type": "object",
                                    "required": ["op"],
                                    "properties": { "op": { "const": "snapshot" } }
                                },
                                {
                                    "type": "object",
                                    "required": ["op", "agent_id"],
                                    "properties": {
                                        "op": { "const": "select" },
                                        "agent_id": { "type": "string" }
                                    }
                                }
                            ]
                        }
                    }
                }
            }
        }"##;

        let ts = generate_module_contract(raw, &[]).expect("codegen succeeds");
        let parsed: syn::File = syn::parse2(ts).expect("generated tokens parse as valid Rust");
        let rendered = quote!(#parsed).to_string();
        assert!(
            rendered.contains("pub const API : & str = \"demo/api\""),
            "{rendered}"
        );
        assert!(
            rendered.contains("pub const AGENT_LIVE_PATTERN : & str = \"demo/events/live/*\""),
            "{rendered}"
        );
        assert!(
            rendered.contains("pub fn agent_live (agent_id : & str) -> String"),
            "{rendered}"
        );
        assert!(
            rendered
                .contains("pub type Headers = std :: collections :: BTreeMap < String , String >"),
            "{rendered}"
        );
        assert!(rendered.contains("rename = \"tool-result\""), "{rendered}");
        assert!(rendered.contains("Nested (Box < Command >)"), "{rendered}");
        assert!(rendered.contains("tag = \"op\""), "{rendered}");
        assert!(
            rendered.contains("pub r#type : Option < String >"),
            "{rendered}"
        );
        assert!(
            rendered.contains("skip_serializing_if = \"Option::is_none\""),
            "{rendered}"
        );
        assert!(rendered.contains("pub tags : Vec < String >"), "{rendered}");
    }

    #[test]
    fn generates_tolerant_unknown_variant_when_x_open_is_true() {
        let raw = r#"{
            "id": "local/open",
            "version": "0.1.0",
            "protocol": "0.1.2",
            "asyncapi": {
                "asyncapi": "3.0.0",
                "info": { "title": "open", "version": "0.1.0" },
                "components": {
                    "schemas": {
                        "OpenKind": { "type": "string", "enum": ["a", "b"], "x-open": true },
                        "OpenInternal": {
                            "x-open": true,
                            "oneOf": [
                                { "type": "object", "required": ["op"], "properties": { "op": { "const": "ping" } } }
                            ]
                        },
                        "OpenExternal": {
                            "x-open": true,
                            "oneOf": [
                                { "const": "Ready" },
                                { "type": "object", "required": ["Text"], "additionalProperties": false, "properties": { "Text": { "type": "string" } } }
                            ]
                        }
                    }
                }
            }
        }"#;
        let ts = generate_module_contract(raw, &[]).expect("open codegen succeeds");
        let parsed: syn::File = syn::parse2(ts).expect("valid rust syntax");
        let rendered = quote!(#parsed).to_string();
        assert!(rendered.contains("# [serde (other)] Unknown"), "{rendered}");
        assert!(
            rendered.contains("# [serde (untagged)] Unknown (serde_json :: Value)"),
            "{rendered}"
        );
    }
}
