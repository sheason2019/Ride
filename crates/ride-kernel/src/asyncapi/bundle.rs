//! Build- and pack-time AsyncAPI 3.0 `$ref` dereferencer and tree-shaker.
//!
//! Resolves external references (`./...`, `../...`, and cached `oci://...`
//! module metadata documents) into a 100% self-contained `module.json` with
//! only local `#/...` references so runtime `ModuleManifest::parse` stays
//! pure, synchronous, and offline-deterministic.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

/// Result of bundling an authoring-time `module.json` into a self-contained manifest.
#[derive(Debug, Clone)]
pub struct BundledManifest {
    pub json: String,
    pub cache_files_read: Vec<PathBuf>,
}

/// Default local cache directory for fetched `oci://` AsyncAPI metadata blobs.
pub fn default_oci_cache_dir() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("RIDE_ASYNCAPI_CACHE_DIR")
        && !explicit.trim().is_empty()
    {
        return Some(PathBuf::from(explicit.trim()));
    }
    if let Ok(home) = std::env::var("RIDE_HOME")
        && !home.trim().is_empty()
    {
        return Some(
            PathBuf::from(home.trim())
                .join("cache")
                .join("asyncapi-oci"),
        );
    }
    let user_home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .ok()?;
    let trimmed = user_home.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(
        PathBuf::from(trimmed)
            .join(crate::host::default_build_flavor().home_dir_name())
            .join("cache")
            .join("asyncapi-oci"),
    )
}

/// Normalizes an `oci://` document URI (without `#fragment`) into a registry reference string.
///
/// Tagless references default to `:protocol-<default_protocol>` (e.g. `:protocol-0.1.2`).
pub(crate) fn normalize_oci_spec(raw_uri: &str, default_protocol: &str) -> Result<String, String> {
    let Some(rest) = raw_uri.strip_prefix("oci://") else {
        return Err(format!(
            "invalid OCI reference `{raw_uri}`: expected `oci://` scheme"
        ));
    };
    let spec = rest.trim();
    if spec.is_empty() || spec.chars().any(char::is_whitespace) {
        return Err(format!(
            "invalid OCI reference `{raw_uri}`: empty or contains whitespace"
        ));
    }
    let Some((registry, repo)) = spec.split_once('/') else {
        return Err(format!(
            "invalid OCI reference `{raw_uri}`: expected `oci://<registry>/<repo>`"
        ));
    };
    if registry.is_empty() || repo.is_empty() {
        return Err(format!(
            "invalid OCI reference `{raw_uri}`: empty registry or repository"
        ));
    }
    if repo.contains("@sha256:") || repo.contains(':') {
        Ok(spec.to_string())
    } else {
        let proto = default_protocol.trim();
        let proto = if proto.is_empty() { "0.1.2" } else { proto };
        Ok(format!("{spec}:protocol-{proto}"))
    }
}

/// Deterministic cache file path for a normalized OCI spec string.
pub fn oci_cache_file(cache_dir: &Path, normalized_spec: &str) -> PathBuf {
    let mut hasher = Sha256::new();
    hasher.update(normalized_spec.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    cache_dir.join(format!("{hex}.json"))
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum DocId {
    Local(PathBuf),
    Oci(String),
}

impl DocId {
    fn display(&self) -> String {
        match self {
            Self::Local(p) => p.display().to_string(),
            Self::Oci(spec) => format!("oci://{spec}"),
        }
    }
}

struct BundleCtx<'a> {
    root_doc: DocId,
    default_protocol: String,
    oci_cache_dir: Option<&'a Path>,
    docs: BTreeMap<DocId, Value>,
    cache_files: BTreeSet<PathBuf>,
    alias_map: BTreeMap<(DocId, String), String>,
    imported_map: BTreeMap<(DocId, String), String>,
    local_inline_schemas: Map<String, Value>,
    final_schemas: Map<String, Value>,
}

/// Bundles `manifest_path` by dereferencing all local relative and cached `oci://`
/// AsyncAPI `$ref`s into local `#/components/schemas/*` entries (tree-shaken).
pub fn bundle_manifest_file(
    manifest_path: &Path,
    oci_cache_dir: Option<&Path>,
) -> Result<BundledManifest, String> {
    let canon_root = manifest_path
        .canonicalize()
        .map_err(|err| format!("failed to resolve `{}`: {err}", manifest_path.display()))?;
    let raw = std::fs::read_to_string(&canon_root)
        .map_err(|err| format!("failed to read `{}`: {err}", canon_root.display()))?;
    let mut root_val: Value = serde_json::from_str(&raw)
        .map_err(|err| format!("failed to parse `{}` as JSON: {err}", canon_root.display()))?;

    let default_protocol = root_val
        .get("protocol")
        .and_then(Value::as_str)
        .unwrap_or("0.1.2")
        .to_string();
    let root_doc = DocId::Local(canon_root);

    let mut ctx = BundleCtx {
        root_doc: root_doc.clone(),
        default_protocol,
        oci_cache_dir,
        docs: BTreeMap::new(),
        cache_files: BTreeSet::new(),
        alias_map: BTreeMap::new(),
        imported_map: BTreeMap::new(),
        local_inline_schemas: Map::new(),
        final_schemas: Map::new(),
    };
    ctx.docs.insert(root_doc.clone(), root_val.clone());

    if root_val
        .get("asyncapi")
        .and_then(Value::as_object)
        .is_none()
    {
        let json = serialize_pretty(&root_val)?;
        return Ok(BundledManifest {
            json,
            cache_files_read: Vec::new(),
        });
    }

    let orig_asyncapi = root_val["asyncapi"].clone();
    let orig_schemas = orig_asyncapi
        .get("components")
        .and_then(|c| c.get("schemas"))
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    // Step A: register explicit root schema aliases and snapshot non-alias local definitions.
    let mut alias_targets: Vec<(String, DocId, String)> = Vec::new();
    for (local_name, val) in &orig_schemas {
        if let Some(ext_ref) = external_ref_string(val) {
            let (target_doc, target_ptr) =
                resolve_ref_target(&root_doc, ext_ref, &ctx.default_protocol)?;
            let (canon_doc, canon_name) = ctx.follow_schema_chain(target_doc, &target_ptr)?;
            ctx.alias_map
                .insert((canon_doc.clone(), canon_name.clone()), local_name.clone());
            alias_targets.push((local_name.clone(), canon_doc, canon_name));
        } else {
            ctx.local_inline_schemas
                .insert(local_name.clone(), val.clone());
        }
    }

    // Step B: rewrite channels, operations, components.messages, and root schemas.
    let mut out_asyncapi = orig_asyncapi
        .as_object()
        .cloned()
        .ok_or_else(|| "`asyncapi` must be a JSON object".to_string())?;

    if let Some(Value::Object(channels)) = out_asyncapi.get("channels").cloned() {
        let mut new_channels = Map::new();
        for (ch_key, ch_val) in channels {
            let expanded = ctx.expand_channel(ch_val)?;
            new_channels.insert(ch_key, expanded);
        }
        out_asyncapi.insert("channels".to_string(), Value::Object(new_channels));
    }

    if let Some(Value::Object(ops)) = out_asyncapi.get("operations").cloned() {
        let mut new_ops = Map::new();
        for (op_key, op_val) in ops {
            let rewritten = ctx.rewrite_value(op_val, &root_doc)?;
            new_ops.insert(op_key, rewritten);
        }
        out_asyncapi.insert("operations".to_string(), Value::Object(new_ops));
    }

    let mut out_components = out_asyncapi
        .get("components")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    if let Some(Value::Object(messages)) = out_components.get("messages").cloned() {
        let mut new_messages = Map::new();
        for (msg_key, msg_val) in messages {
            let expanded = ctx.expand_message(msg_val, &root_doc)?;
            new_messages.insert(msg_key, expanded);
        }
        out_components.insert("messages".to_string(), Value::Object(new_messages));
    }

    // Expand explicit root alias schemas first so their canonical names are locked in.
    for (local_name, canon_doc, canon_name) in alias_targets {
        ctx.import_schema_as(&canon_doc, &canon_name, &local_name)?;
    }

    // Rewrite remaining non-alias root schemas.
    for (local_name, val) in &ctx.local_inline_schemas.clone() {
        let rewritten = ctx.rewrite_value(val.clone(), &root_doc)?;
        ctx.final_schemas.insert(local_name.clone(), rewritten);
    }

    if ctx.final_schemas.is_empty() {
        out_components.remove("schemas");
    } else {
        out_components.insert("schemas".to_string(), Value::Object(ctx.final_schemas));
    }
    if out_components.is_empty() {
        out_asyncapi.remove("components");
    } else {
        out_asyncapi.insert("components".to_string(), Value::Object(out_components));
    }
    root_val["asyncapi"] = Value::Object(out_asyncapi);

    // Step C: enforce zero external `$ref`s and zero dangling schema refs.
    validate_self_contained(&root_val)?;

    let json = serialize_pretty(&root_val)?;
    Ok(BundledManifest {
        json,
        cache_files_read: ctx.cache_files.into_iter().collect(),
    })
}

/// Scans `manifest_path` (and reachable local relative files; also follows already-cached
/// OCI metadata docs when `cache_dir` is `Some`) for external `oci://` specs.
/// When `uncached_only` is `true`, returns only specs absent from `cache_dir`.
pub fn collect_oci_specs(
    manifest_path: &Path,
    cache_dir: Option<&Path>,
    uncached_only: bool,
) -> Result<Vec<String>, String> {
    let canon_root = manifest_path
        .canonicalize()
        .map_err(|err| format!("failed to resolve `{}`: {err}", manifest_path.display()))?;
    let raw = std::fs::read_to_string(&canon_root)
        .map_err(|err| format!("failed to read `{}`: {err}", canon_root.display()))?;
    let root_val: Value = serde_json::from_str(&raw)
        .map_err(|err| format!("failed to parse `{}` as JSON: {err}", canon_root.display()))?;
    let default_protocol = root_val
        .get("protocol")
        .and_then(Value::as_str)
        .unwrap_or("0.1.2")
        .to_string();

    let mut visited = BTreeSet::new();
    let mut queue = vec![(DocId::Local(canon_root), root_val)];
    let mut specs = BTreeSet::new();

    while let Some((doc_id, val)) = queue.pop() {
        if !visited.insert(doc_id.clone()) {
            continue;
        }
        let Some(asyncapi) = val.get("asyncapi") else {
            continue;
        };
        let mut refs = Vec::new();
        gather_raw_refs(asyncapi, &mut refs);
        for raw_ref in refs {
            if raw_ref.starts_with('#') {
                continue;
            }
            let (target_doc, _) = resolve_ref_target(&doc_id, &raw_ref, &default_protocol)?;
            match target_doc {
                DocId::Local(path) => {
                    if !visited.contains(&DocId::Local(path.clone())) {
                        let text = std::fs::read_to_string(&path)
                            .map_err(|err| format!("failed to read `{}`: {err}", path.display()))?;
                        let parsed: Value = serde_json::from_str(&text).map_err(|err| {
                            format!("failed to parse `{}`: {err}", path.display())
                        })?;
                        queue.push((DocId::Local(path), parsed));
                    }
                }
                DocId::Oci(spec) => {
                    if let Some(dir) = cache_dir {
                        let cached_path = oci_cache_file(dir, &spec);
                        if cached_path.is_file() {
                            if !uncached_only {
                                specs.insert(spec.clone());
                            }
                            if !visited.contains(&DocId::Oci(spec.clone())) {
                                let text =
                                    std::fs::read_to_string(&cached_path).map_err(|err| {
                                        format!("failed to read `{}`: {err}", cached_path.display())
                                    })?;
                                let parsed: Value = serde_json::from_str(&text).map_err(|err| {
                                    format!("failed to parse `{}`: {err}", cached_path.display())
                                })?;
                                queue.push((DocId::Oci(spec), parsed));
                            }
                        } else {
                            specs.insert(spec);
                        }
                    } else {
                        specs.insert(spec);
                    }
                }
            }
        }
    }
    Ok(specs.into_iter().collect())
}

/// Returns the first non-local (`!starts_with("#/")`) `$ref` found inside `value`.
pub fn find_external_ref(value: &Value) -> Option<String> {
    match value {
        Value::Array(arr) => arr.iter().find_map(find_external_ref),
        Value::Object(map) => {
            if let Some(Value::String(r)) = map.get("$ref")
                && !r.starts_with("#/")
            {
                return Some(r.clone());
            }
            map.values().find_map(find_external_ref)
        }
        _ => None,
    }
}

/// Verifies that a bundled manifest contains zero external `$ref`s and zero dangling
/// `#/components/schemas/<Name>` pointers.
fn validate_self_contained(root: &Value) -> Result<(), String> {
    let Some(asyncapi) = root.get("asyncapi") else {
        return Ok(());
    };
    if let Some(ext) = find_external_ref(asyncapi) {
        return Err(format!(
            "external $ref `{ext}` remains after bundling; manifest must be self-contained"
        ));
    }
    let schemas = asyncapi
        .get("components")
        .and_then(|c| c.get("schemas"))
        .and_then(Value::as_object);
    let mut refs = Vec::new();
    gather_raw_refs(asyncapi, &mut refs);
    for raw_ref in refs {
        if let Some(name) = raw_ref.strip_prefix("#/components/schemas/")
            && !schemas.is_some_and(|m| m.contains_key(name))
        {
            return Err(format!(
                "dangling schema reference `{raw_ref}` after bundling"
            ));
        }
    }
    Ok(())
}

impl BundleCtx<'_> {
    fn load_doc(&mut self, doc_id: &DocId) -> Result<Value, String> {
        if let Some(existing) = self.docs.get(doc_id) {
            return Ok(existing.clone());
        }
        let path = match doc_id {
            DocId::Local(p) => p.clone(),
            DocId::Oci(spec) => {
                let Some(cache_dir) = self.oci_cache_dir else {
                    return Err(format!(
                        "external OCI reference `oci://{spec}` is not cached; run `ride module pull-deps` or `ride module check`"
                    ));
                };
                let file = oci_cache_file(cache_dir, spec);
                if !file.is_file() {
                    return Err(format!(
                        "external OCI reference `oci://{spec}` is not cached at `{}`; run `ride module pull-deps` or `ride module check`",
                        file.display()
                    ));
                }
                self.cache_files.insert(file.clone());
                file
            }
        };
        let raw = std::fs::read_to_string(&path)
            .map_err(|err| format!("failed to read `{}`: {err}", path.display()))?;
        let val: Value = serde_json::from_str(&raw)
            .map_err(|err| format!("failed to parse `{}` as JSON: {err}", path.display()))?;
        self.docs.insert(doc_id.clone(), val.clone());
        Ok(val)
    }

    fn follow_schema_chain(
        &mut self,
        mut doc_id: DocId,
        pointer: &str,
    ) -> Result<(DocId, String), String> {
        let mut cur_ptr = pointer.to_string();
        let mut seen = BTreeSet::new();
        loop {
            let schema_name = extract_schema_name(&cur_ptr).ok_or_else(|| {
                format!(
                    "expected schema pointer (`#/components/schemas/<Name>` or `#/asyncapi/components/schemas/<Name>`), got `{}` in `{}`",
                    cur_ptr,
                    doc_id.display()
                )
            })?;
            if !seen.insert((doc_id.clone(), schema_name.clone())) {
                return Err(format!(
                    "cyclic schema $ref chain involving `{schema_name}` in `{}`",
                    doc_id.display()
                ));
            }
            let doc = self.load_doc(&doc_id)?;
            let target = resolve_json_pointer(&doc, &cur_ptr)?;
            if let Some(next_ref) = single_ref_string(target) {
                let (next_doc, next_ptr) =
                    resolve_ref_target(&doc_id, next_ref, &self.default_protocol)?;
                doc_id = next_doc;
                cur_ptr = next_ptr;
            } else {
                return Ok((doc_id, schema_name));
            }
        }
    }

    fn expand_channel(&mut self, ch_val: Value) -> Result<Value, String> {
        let Some(mut ch_obj) = ch_val.as_object().cloned() else {
            return Ok(ch_val);
        };
        let (base_doc, mut merged) = if let Some(Value::String(r)) = ch_obj.remove("$ref") {
            let (target_doc, target_ptr) =
                resolve_ref_target(&self.root_doc, &r, &self.default_protocol)?;
            let doc = self.load_doc(&target_doc)?;
            let target = resolve_json_pointer(&doc, &target_ptr)?
                .as_object()
                .cloned()
                .ok_or_else(|| format!("channel $ref `{r}` does not resolve to an object"))?;
            let mut stripped = target;
            stripped.remove("x-default-permissions");
            stripped.remove("x-allow-list");
            (target_doc, stripped)
        } else {
            (self.root_doc.clone(), Map::new())
        };

        if let Some(Value::Object(msgs)) = merged.remove("messages") {
            let mut new_msgs = Map::new();
            for (k, v) in msgs {
                new_msgs.insert(k, self.expand_message(v, &base_doc)?);
            }
            merged.insert("messages".to_string(), Value::Object(new_msgs));
        }

        // Apply local sibling keys on top so local overrides win.
        let root_doc = self.root_doc.clone();
        for (k, v) in ch_obj {
            if k == "messages"
                && let Value::Object(local_msgs) = v
            {
                let mut existing = merged
                    .remove("messages")
                    .and_then(|m| m.as_object().cloned())
                    .unwrap_or_default();
                for (mk, mv) in local_msgs {
                    existing.insert(mk, self.expand_message(mv, &root_doc)?);
                }
                merged.insert("messages".to_string(), Value::Object(existing));
            } else {
                merged.insert(k, self.rewrite_value(v, &root_doc)?);
            }
        }
        Ok(Value::Object(merged))
    }

    fn expand_message(&mut self, msg_val: Value, current_doc: &DocId) -> Result<Value, String> {
        let Some(mut msg_obj) = msg_val.as_object().cloned() else {
            return Ok(msg_val);
        };
        let Some(Value::String(r)) = msg_obj.get("$ref").cloned() else {
            return self.rewrite_value(Value::Object(msg_obj), current_doc);
        };
        if r.starts_with('#') && current_doc == &self.root_doc {
            return Ok(Value::Object(msg_obj));
        }
        msg_obj.remove("$ref");
        let (target_doc, target_ptr) = resolve_ref_target(current_doc, &r, &self.default_protocol)?;
        let doc = self.load_doc(&target_doc)?;
        let target = resolve_json_pointer(&doc, &target_ptr)?
            .as_object()
            .cloned()
            .ok_or_else(|| format!("message $ref `{r}` does not resolve to an object"))?;
        let mut expanded = self.expand_message(Value::Object(target), &target_doc)?;
        if let Value::Object(ref mut exp_map) = expanded {
            for (k, v) in msg_obj {
                exp_map.insert(k, self.rewrite_value(v, current_doc)?);
            }
        }
        Ok(expanded)
    }

    fn rewrite_value(&mut self, val: Value, current_doc: &DocId) -> Result<Value, String> {
        match val {
            Value::Array(arr) => {
                let mut out = Vec::with_capacity(arr.len());
                for item in arr {
                    out.push(self.rewrite_value(item, current_doc)?);
                }
                Ok(Value::Array(out))
            }
            Value::Object(map) => {
                if let Some(Value::String(r)) = map.get("$ref") {
                    if map.len() == 1 {
                        return self.rewrite_ref(r, current_doc);
                    }
                    let mut out = Map::new();
                    for (k, v) in map {
                        if k == "$ref" {
                            if let Value::String(ref_str) = v {
                                let resolved = self.rewrite_ref(&ref_str, current_doc)?;
                                if let Some(new_r) = resolved.get("$ref").cloned() {
                                    out.insert(k, new_r);
                                }
                            }
                        } else {
                            out.insert(k, self.rewrite_value(v, current_doc)?);
                        }
                    }
                    return Ok(Value::Object(out));
                }
                let mut out = Map::new();
                for (k, v) in map {
                    out.insert(k, self.rewrite_value(v, current_doc)?);
                }
                Ok(Value::Object(out))
            }
            other => Ok(other),
        }
    }

    fn rewrite_ref(&mut self, raw_ref: &str, current_doc: &DocId) -> Result<Value, String> {
        if raw_ref.starts_with("#/channels/") && current_doc == &self.root_doc {
            return Ok(serde_json::json!({ "$ref": raw_ref }));
        }
        if raw_ref.starts_with("#/components/messages/") && current_doc == &self.root_doc {
            return Ok(serde_json::json!({ "$ref": raw_ref }));
        }
        if let Some(local_name) = raw_ref.strip_prefix("#/components/schemas/")
            && current_doc == &self.root_doc
        {
            return Ok(serde_json::json!({ "$ref": format!("#/components/schemas/{local_name}") }));
        }
        let (target_doc, target_ptr) =
            resolve_ref_target(current_doc, raw_ref, &self.default_protocol)?;
        if target_doc == self.root_doc
            && (target_ptr.starts_with("#/channels/")
                || target_ptr.starts_with("#/components/messages/"))
        {
            return Ok(serde_json::json!({ "$ref": target_ptr }));
        }
        let (canon_doc, canon_name) = self.follow_schema_chain(target_doc, &target_ptr)?;
        if canon_doc == self.root_doc {
            return Ok(serde_json::json!({ "$ref": format!("#/components/schemas/{canon_name}") }));
        }
        let root_name = self.ensure_schema_imported(&canon_doc, &canon_name)?;
        Ok(serde_json::json!({ "$ref": format!("#/components/schemas/{root_name}") }))
    }

    fn ensure_schema_imported(
        &mut self,
        doc_id: &DocId,
        schema_name: &str,
    ) -> Result<String, String> {
        let key = (doc_id.clone(), schema_name.to_string());
        if let Some(existing) = self.imported_map.get(&key) {
            return Ok(existing.clone());
        }
        let root_name = self
            .alias_map
            .get(&key)
            .cloned()
            .unwrap_or_else(|| schema_name.to_string());
        self.import_schema_as(doc_id, schema_name, &root_name)?;
        Ok(root_name)
    }

    fn import_schema_as(
        &mut self,
        doc_id: &DocId,
        schema_name: &str,
        root_name: &str,
    ) -> Result<(), String> {
        let key = (doc_id.clone(), schema_name.to_string());
        if self.imported_map.contains_key(&key) {
            return Ok(());
        }
        let doc = self.load_doc(doc_id)?;
        let ptr = format!("#/components/schemas/{}", escape_json_pointer(schema_name));
        let raw_schema = resolve_json_pointer(&doc, &ptr)?.clone();

        // Register before recursing so self/mutual recursion terminates cleanly.
        self.imported_map.insert(key, root_name.to_string());
        let rewritten = self.rewrite_value(raw_schema, doc_id)?;

        if let Some(local_def) = self.local_inline_schemas.get(root_name)
            && *local_def != rewritten
        {
            return Err(format!(
                "schema name collision on `{root_name}` imported from `{}`; add an explicit alias in `components.schemas`",
                doc_id.display()
            ));
        }
        if let Some(existing) = self.final_schemas.get(root_name)
            && *existing != rewritten
        {
            return Err(format!(
                "schema name collision on `{root_name}` imported from `{}`; add an explicit alias in `components.schemas`",
                doc_id.display()
            ));
        }
        self.final_schemas.insert(root_name.to_string(), rewritten);
        Ok(())
    }
}

fn external_ref_string(val: &Value) -> Option<&str> {
    let r = single_ref_string(val)?;
    (!r.starts_with('#')).then_some(r)
}

fn single_ref_string(val: &Value) -> Option<&str> {
    let obj = val.as_object()?;
    if obj.len() != 1 {
        return None;
    }
    obj.get("$ref")?.as_str()
}

fn resolve_ref_target(
    current_doc: &DocId,
    raw_ref: &str,
    default_protocol: &str,
) -> Result<(DocId, String), String> {
    let (doc_part, frag_part) = match raw_ref.split_once('#') {
        Some((d, f)) => (d, format!("#{f}")),
        None => (raw_ref, String::new()),
    };
    if doc_part.is_empty() {
        return Ok((current_doc.clone(), frag_part));
    }
    if doc_part.starts_with("oci://") {
        let normalized = normalize_oci_spec(doc_part, default_protocol)?;
        return Ok((DocId::Oci(normalized), frag_part));
    }
    if doc_part.contains("://") {
        return Err(format!(
            "unsupported $ref URI scheme in `{raw_ref}`; only relative file paths and `oci://` are allowed"
        ));
    }
    if doc_part.starts_with('/') {
        return Err(format!(
            "absolute path $ref `{raw_ref}` is not allowed; use a relative path or `oci://`"
        ));
    }
    match current_doc {
        DocId::Local(cur_path) => {
            let parent = cur_path.parent().unwrap_or_else(|| Path::new("."));
            let joined = parent.join(doc_part);
            let canon = joined.canonicalize().map_err(|err| {
                format!(
                    "failed to resolve $ref `{raw_ref}` from `{}`: {err}",
                    cur_path.display()
                )
            })?;
            Ok((DocId::Local(canon), frag_part))
        }
        DocId::Oci(spec) => Err(format!(
            "relative file $ref `{raw_ref}` is not allowed inside OCI document `oci://{spec}`"
        )),
    }
}

fn resolve_json_pointer<'a>(doc: &'a Value, pointer: &str) -> Result<&'a Value, String> {
    let stripped = pointer
        .strip_prefix("#/")
        .ok_or_else(|| format!("JSON pointer `{pointer}` must start with `#/`"))?;
    let (mut cur, rest) = if let Some(after) = stripped.strip_prefix("asyncapi/") {
        (
            doc.get("asyncapi")
                .ok_or_else(|| format!("document missing `asyncapi` for `{pointer}`"))?,
            after,
        )
    } else if stripped == "asyncapi" {
        return doc
            .get("asyncapi")
            .ok_or_else(|| format!("document missing `asyncapi` for `{pointer}`"));
    } else if stripped.starts_with("channels/") || stripped.starts_with("components/") {
        (doc.get("asyncapi").unwrap_or(doc), stripped)
    } else {
        (doc, stripped)
    };
    for raw_seg in rest.split('/') {
        let seg = unescape_json_pointer(raw_seg);
        cur = cur
            .get(&seg)
            .ok_or_else(|| format!("JSON pointer `{pointer}` not found (missing `{seg}`)"))?;
    }
    Ok(cur)
}

fn extract_schema_name(pointer: &str) -> Option<String> {
    let rest = pointer
        .strip_prefix("#/asyncapi/components/schemas/")
        .or_else(|| pointer.strip_prefix("#/components/schemas/"))?;
    if rest.is_empty() || rest.contains('/') {
        return None;
    }
    Some(unescape_json_pointer(rest))
}

fn escape_json_pointer(raw: &str) -> String {
    raw.replace('~', "~0").replace('/', "~1")
}

fn unescape_json_pointer(raw: &str) -> String {
    raw.replace("~1", "/").replace("~0", "~")
}

fn gather_raw_refs(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Array(arr) => {
            for item in arr {
                gather_raw_refs(item, out);
            }
        }
        Value::Object(map) => {
            if let Some(Value::String(r)) = map.get("$ref") {
                out.push(r.clone());
            }
            for v in map.values() {
                gather_raw_refs(v, out);
            }
        }
        _ => {}
    }
}

fn serialize_pretty(val: &Value) -> Result<String, String> {
    let mut s = serde_json::to_string_pretty(val).map_err(|err| err.to_string())?;
    s.push('\n');
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn bundles_relative_refs_aliases_strips_channel_acl_and_tree_shakes() {
        let tmp = tempfile::tempdir().unwrap();
        let prov_dir = tmp.path().join("provider");
        let agent_dir = tmp.path().join("agent");
        let peer_dir = tmp.path().join("peer");
        std::fs::create_dir_all(&prov_dir).unwrap();
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&peer_dir).unwrap();

        std::fs::write(
            prov_dir.join("module.json"),
            serde_json::to_string_pretty(&json!({
                "id": "ghcr.io/acme/provider",
                "protocol": "0.1.2",
                "asyncapi": {
                    "asyncapi": "3.0.0",
                    "info": { "title": "p", "version": "0.1.0" },
                    "components": {
                        "schemas": {
                            "Usage": { "type": "object", "properties": { "n": { "type": "integer" } } },
                            "UnusedType": { "type": "string" }
                        }
                    }
                }
            }))
            .unwrap(),
        )
        .unwrap();

        std::fs::write(
            agent_dir.join("module.json"),
            serde_json::to_string_pretty(&json!({
                "id": "ghcr.io/acme/agent",
                "protocol": "0.1.2",
                "asyncapi": {
                    "asyncapi": "3.0.0",
                    "info": { "title": "a", "version": "0.1.0" },
                    "channels": {
                        "api": {
                            "address": "agent/api",
                            "x-default-permissions": "approve",
                            "x-allow-list": ["ghcr.io/acme/peer"],
                            "messages": {
                                "reply": { "payload": { "$ref": "#/components/schemas/ApiReply" } }
                            }
                        }
                    },
                    "components": {
                        "schemas": {
                            "AgentView": {
                                "type": "object",
                                "required": ["usage"],
                                "properties": {
                                    "usage": { "$ref": "../provider/module.json#/asyncapi/components/schemas/Usage" }
                                }
                            },
                            "ApiReply": {
                                "type": "object",
                                "properties": {
                                    "view": { "$ref": "#/components/schemas/AgentView" }
                                }
                            },
                            "UnusedAgentType": { "type": "boolean" }
                        }
                    }
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let peer_manifest = peer_dir.join("module.json");
        std::fs::write(
            &peer_manifest,
            serde_json::to_string_pretty(&json!({
                "id": "ghcr.io/acme/peer",
                "protocol": "0.1.2",
                "asyncapi": {
                    "asyncapi": "3.0.0",
                    "info": { "title": "peer", "version": "0.1.0" },
                    "channels": {
                        "agentApi": { "$ref": "../agent/module.json#/asyncapi/channels/api" },
                        "openEvent": {
                            "address": "agent/events/open",
                            "messages": {
                                "event": {
                                    "payload": {
                                        "$ref": "../agent/module.json#/asyncapi/components/schemas/AgentView",
                                        "x-open": true
                                    }
                                }
                            }
                        }
                    },
                    "components": {
                        "schemas": {
                            "AgentInfo": { "$ref": "../agent/module.json#/asyncapi/components/schemas/AgentView" },
                            "AgentView": {
                                "type": "object",
                                "required": ["display_name"],
                                "properties": { "display_name": { "type": "string" } }
                            }
                        }
                    }
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let bundled = bundle_manifest_file(&peer_manifest, None).expect("bundles cleanly");
        let bundled_val: Value = serde_json::from_str(&bundled.json).unwrap();
        assert!(find_external_ref(&bundled_val["asyncapi"]).is_none());

        let api_ch = &bundled_val["asyncapi"]["channels"]["agentApi"];
        assert_eq!(api_ch["address"], "agent/api");
        assert!(api_ch.get("x-default-permissions").is_none());
        assert!(api_ch.get("x-allow-list").is_none());

        let schemas = bundled_val["asyncapi"]["components"]["schemas"]
            .as_object()
            .unwrap();
        assert!(schemas.contains_key("AgentView"));
        assert!(schemas.contains_key("AgentInfo"));
        assert!(schemas.contains_key("ApiReply"));
        assert!(schemas.contains_key("Usage"));
        assert!(!schemas.contains_key("UnusedType"));
        assert!(!schemas.contains_key("UnusedAgentType"));

        // Local AgentView untouched; ApiReply points to aliased AgentInfo!
        assert!(
            schemas["AgentView"]["properties"]
                .get("display_name")
                .is_some()
        );
        assert!(schemas["AgentInfo"]["properties"].get("usage").is_some());
        assert_eq!(
            schemas["ApiReply"]["properties"]["view"]["$ref"],
            "#/components/schemas/AgentInfo"
        );
        assert_eq!(
            schemas["AgentInfo"]["properties"]["usage"]["$ref"],
            "#/components/schemas/Usage"
        );
        let open_payload =
            &bundled_val["asyncapi"]["channels"]["openEvent"]["messages"]["event"]["payload"];
        assert_eq!(open_payload["$ref"], "#/components/schemas/AgentInfo");
        assert_eq!(open_payload["x-open"], json!(true));
    }

    #[test]
    fn rejects_unaliased_schema_collision_and_ref_cycles() {
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("a.json");
        let b = tmp.path().join("b.json");
        std::fs::write(
            &b,
            json!({
                "id": "local/b",
                "protocol": "0.1.2",
                "asyncapi": {
                    "asyncapi": "3.0.0",
                    "info": { "title": "b", "version": "0.1.0" },
                    "components": {
                        "schemas": {
                            "Shared": { "type": "string" },
                            "Holder": {
                                "type": "object",
                                "properties": { "s": { "$ref": "#/components/schemas/Shared" } }
                            }
                        }
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            &a,
            json!({
                "id": "local/a",
                "protocol": "0.1.2",
                "asyncapi": {
                    "asyncapi": "3.0.0",
                    "info": { "title": "a", "version": "0.1.0" },
                    "channels": {
                        "c": {
                            "address": "a/c",
                            "messages": {
                                "m": { "payload": { "$ref": "./b.json#/asyncapi/components/schemas/Holder" } }
                            }
                        }
                    },
                    "components": {
                        "schemas": {
                            "Shared": { "type": "integer" }
                        }
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        let err = bundle_manifest_file(&a, None).unwrap_err();
        assert!(err.contains("collision") && err.contains("Shared"), "{err}");

        // Cross-file pure $ref cycle.
        let c1 = tmp.path().join("c1.json");
        let c2 = tmp.path().join("c2.json");
        std::fs::write(
            &c1,
            json!({
                "protocol": "0.1.2",
                "asyncapi": {
                    "components": { "schemas": { "X": { "$ref": "./c2.json#/asyncapi/components/schemas/Y" } } }
                }
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            &c2,
            json!({
                "protocol": "0.1.2",
                "asyncapi": {
                    "components": { "schemas": { "Y": { "$ref": "./c1.json#/asyncapi/components/schemas/X" } } }
                }
            })
            .to_string(),
        )
        .unwrap();
        let cyc_err = bundle_manifest_file(&c1, None).unwrap_err();
        assert!(cyc_err.contains("cyclic"), "{cyc_err}");
    }

    #[test]
    fn resolves_cached_oci_refs_and_handles_self_recursive_schemas() {
        let tmp = tempfile::tempdir().unwrap();
        let cache_dir = tmp.path().join("cache");
        std::fs::create_dir_all(&cache_dir).unwrap();

        let normalized = normalize_oci_spec("oci://ghcr.io/acme/upstream", "0.1.2").unwrap();
        assert_eq!(normalized, "ghcr.io/acme/upstream:protocol-0.1.2");

        let upstream_json = json!({
            "id": "ghcr.io/acme/upstream",
            "protocol": "0.1.2",
            "asyncapi": {
                "asyncapi": "3.0.0",
                "info": { "title": "u", "version": "0.1.0" },
                "components": {
                    "schemas": {
                        "TreeNode": {
                            "type": "object",
                            "required": ["id"],
                            "properties": {
                                "id": { "type": "string" },
                                "next": { "anyOf": [{ "$ref": "#/components/schemas/TreeNode" }, { "type": "null" }] }
                            }
                        }
                    }
                }
            }
        });
        let consumer = tmp.path().join("module.json");
        std::fs::write(
            &consumer,
            json!({
                "id": "local/consumer",
                "protocol": "0.1.2",
                "asyncapi": {
                    "asyncapi": "3.0.0",
                    "info": { "title": "c", "version": "0.1.0" },
                    "channels": {
                        "c": {
                            "address": "c/rpc",
                            "messages": {
                                "req": {
                                    "payload": { "$ref": "oci://ghcr.io/acme/upstream#/asyncapi/components/schemas/TreeNode" }
                                }
                            }
                        }
                    }
                }
            })
            .to_string(),
        )
        .unwrap();

        let uncached = collect_oci_specs(&consumer, Some(&cache_dir), true).unwrap();
        assert_eq!(uncached, vec![normalized.clone()]);
        let err = bundle_manifest_file(&consumer, Some(&cache_dir)).unwrap_err();
        assert!(err.contains("not cached"), "{err}");

        std::fs::write(
            oci_cache_file(&cache_dir, &normalized),
            serde_json::to_string(&upstream_json).unwrap(),
        )
        .unwrap();
        assert!(
            collect_oci_specs(&consumer, Some(&cache_dir), true)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            collect_oci_specs(&consumer, Some(&cache_dir), false).unwrap(),
            vec![normalized]
        );

        let bundled =
            bundle_manifest_file(&consumer, Some(&cache_dir)).expect("bundles from cache");
        let bundled_val: Value = serde_json::from_str(&bundled.json).unwrap();
        assert!(find_external_ref(&bundled_val["asyncapi"]).is_none());
        assert_eq!(bundled.cache_files_read.len(), 1);
        assert!(
            bundled_val["asyncapi"]["components"]["schemas"]
                .get("TreeNode")
                .is_some()
        );
    }
}
