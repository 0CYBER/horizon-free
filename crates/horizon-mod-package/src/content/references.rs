//! Offline reference checks for content mods, run by `cargo horizon-mod check` and `build`.
//!
//! [`Content::read`] stays unchanged so what the game accepts at load is unchanged. This module
//! catches broken references within the mod's own namespaces (missing textures or models,
//! undeclared ids in recipes, tags, or loot tables, blocks without a blockstate, and unreadable
//! asset/data JSON) and emits non-fatal warnings for incomplete local files (missing loot table,
//! `en_us.json` name, item definition, or `side = "client"` with registry content).
//!
//! Completeness rule: hard errors are reported only when the tool has a complete offline view of
//! what the game would load. Ids outside the mod's owned namespaces are skipped; own-id checks
//! are skipped for code mods (`[native]` / `[wasm]`); file-existence checks are skipped when
//! `[[jar]]` layers are declared; and recipe id errors become warnings when `recipe_filter/` files
//! are present.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde_json::Value;

use crate::content::{Content, RenderShape, reader_of};
use crate::manifest::{Manifest, Side};

/// Severity of a reference-check finding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

/// One problem or warning found in a content mod.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub severity: Severity,
    pub file: String,
    pub message: String,
}

impl fmt::Display for Finding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.file, self.message)
    }
}

/// All findings produced by [`check`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub findings: Vec<Finding>,
}

impl Report {
    pub fn errors(&self) -> impl Iterator<Item = &Finding> {
        self.findings
            .iter()
            .filter(|f| f.severity == Severity::Error)
    }

    pub fn warnings(&self) -> impl Iterator<Item = &Finding> {
        self.findings
            .iter()
            .filter(|f| f.severity == Severity::Warning)
    }

    pub fn has_errors(&self) -> bool {
        self.findings.iter().any(|f| f.severity == Severity::Error)
    }

    pub fn is_empty(&self) -> bool {
        self.findings.is_empty()
    }

    /// Formats all error findings, one per line, for CLI error output.
    pub fn format_errors(&self) -> String {
        self.errors()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Formats all warning findings, one per line, prefixed with `warning: `.
    pub fn format_warnings(&self) -> String {
        self.warnings()
            .map(|f| format!("warning: {f}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn error(&mut self, file: impl Into<String>, message: impl Into<String>) {
        self.findings.push(Finding {
            severity: Severity::Error,
            file: file.into(),
            message: message.into(),
        });
    }

    fn warn(&mut self, file: impl Into<String>, message: impl Into<String>) {
        self.findings.push(Finding {
            severity: Severity::Warning,
            file: file.into(),
            message: message.into(),
        });
    }

    fn push(&mut self, severity: Severity, file: impl Into<String>, message: impl Into<String>) {
        self.findings.push(Finding {
            severity,
            file: file.into(),
            message: message.into(),
        });
    }
}

/// Checks a loaded mod's [`Content`] for broken internal references and missing companion files.
pub fn check(content: &Content, manifest: &Manifest) -> Result<Report, String> {
    let mut report = Report::default();
    let owned: Vec<String> = manifest.owned_namespaces().map(str::to_owned).collect();
    let is_code_mod = manifest.native.is_some() || manifest.wasm.is_some();
    let check_own_ids = !is_code_mod;
    let check_files = manifest.jar.is_empty();

    let file_set: BTreeSet<&str> = content.files.iter().map(String::as_str).collect();
    let has_recipe_filters = content.files.iter().any(|f| {
        let mut parts = f.splitn(3, '/');
        parts.next() == Some("data")
            && parts.next().is_some()
            && parts
                .next()
                .is_some_and(|rest| rest.starts_with("recipe_filter/") && rest.ends_with(".json"))
    });

    let declared_blocks: BTreeSet<String> = content.blocks.iter().map(|b| b.id.clone()).collect();
    let declared_items: BTreeSet<String> = content
        .items
        .iter()
        .map(|i| i.id.clone())
        .chain(
            content
                .blocks
                .iter()
                .filter(|b| b.item)
                .map(|b| b.id.clone()),
        )
        .collect();
    let declared_fluids: BTreeSet<String> = content
        .fluids
        .iter()
        .flat_map(|f| {
            let mut ids = vec![f.id.clone()];
            if f.world.is_some() {
                ids.push(f.flowing_id());
            }
            ids
        })
        .collect();
    let declared_entity_types: BTreeSet<String> =
        content.entity_types.iter().map(|e| e.id.clone()).collect();
    let fluid_world_blocks: BTreeSet<String> = content
        .fluids
        .iter()
        .filter(|f| f.world.is_some())
        .map(|f| f.id.clone())
        .collect();

    // Warn when registry content is declared with `side = "client"`.
    if manifest.side == Side::Client {
        let has_registry_content = content.files.iter().any(|name| {
            let mut parts = name.splitn(3, '/');
            let (top, ns, rest) = (parts.next(), parts.next(), parts.next());
            top == Some("data")
                && ns.is_some_and(|ns| is_owned(ns, &owned))
                && rest.is_some_and(|rest| rest.starts_with("horizon/"))
        });
        if has_registry_content {
            report.warn(
                "horizon-mod.toml",
                "mod declares registry content with side = \"client\"; set side = \"both\" so servers accept clients with this mod",
            );
        }
    }

    let mut reader = reader_of(&content.source)?;
    let mut lang_keys: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    for name in &content.files {
        if !name.ends_with(".json") {
            continue;
        }
        let mut parts = name.splitn(3, '/');
        let (top, ns, rest) = (
            parts.next().unwrap_or(""),
            parts.next().unwrap_or(""),
            parts.next().unwrap_or(""),
        );

        match top {
            "assets" => {
                if rest.starts_with("blockstates/") {
                    let bytes = reader.read(name)?;
                    match parse_json(&bytes) {
                        Ok(val) => check_blockstate(
                            name,
                            &val,
                            &owned,
                            &file_set,
                            check_files,
                            &mut report,
                        ),
                        Err(e) => report.error(name, format!("invalid JSON: {e}")),
                    }
                } else if rest.starts_with("models/") {
                    let bytes = reader.read(name)?;
                    match parse_first_json(&bytes) {
                        Ok(val) => {
                            check_model(name, &val, &owned, &file_set, check_files, &mut report)
                        }
                        Err(e) => report.error(name, format!("invalid model JSON: {e}")),
                    }
                } else if rest.starts_with("items/") {
                    let bytes = reader.read(name)?;
                    match parse_json(&bytes) {
                        Ok(val) => check_item_definition(
                            name,
                            &val,
                            &owned,
                            &file_set,
                            check_files,
                            &mut report,
                        ),
                        Err(e) => report.error(name, format!("invalid JSON: {e}")),
                    }
                } else if rest == "lang/en_us.json" && is_owned(ns, &owned) {
                    let bytes = reader.read(name)?;
                    match parse_json(&bytes) {
                        Ok(Value::Object(map)) => {
                            lang_keys.insert(ns.to_owned(), map.keys().cloned().collect());
                        }
                        Ok(_) => {
                            report.error(name, "expected a JSON object of translation keys");
                        }
                        Err(e) => report.error(name, format!("invalid JSON: {e}")),
                    }
                }
            }
            "data" => {
                if rest.starts_with("recipe/") {
                    let bytes = reader.read(name)?;
                    match parse_json(&bytes) {
                        Ok(val) => {
                            let severity = if has_recipe_filters {
                                Severity::Warning
                            } else {
                                Severity::Error
                            };
                            check_recipe(
                                name,
                                &val,
                                &owned,
                                &declared_items,
                                &file_set,
                                check_own_ids,
                                check_files,
                                severity,
                                &mut report,
                            );
                        }
                        Err(e) => report.error(name, format!("invalid JSON: {e}")),
                    }
                } else if let Some(tag_rest) = rest.strip_prefix("tags/") {
                    let bytes = reader.read(name)?;
                    match parse_json(&bytes) {
                        Ok(val) => check_tag(
                            name,
                            tag_rest,
                            &val,
                            &owned,
                            &declared_blocks,
                            &declared_items,
                            &declared_fluids,
                            &declared_entity_types,
                            &file_set,
                            check_own_ids,
                            check_files,
                            &mut report,
                        ),
                        Err(e) => report.error(name, format!("invalid JSON: {e}")),
                    }
                } else if rest.starts_with("loot_table/") {
                    let bytes = reader.read(name)?;
                    match parse_json(&bytes) {
                        Ok(val) => check_loot_table(
                            name,
                            &val,
                            &owned,
                            &declared_blocks,
                            &declared_items,
                            &file_set,
                            check_own_ids,
                            check_files,
                            &mut report,
                        ),
                        Err(e) => report.error(name, format!("invalid JSON: {e}")),
                    }
                }
            }
            _ => {}
        }
    }

    // Completeness checks for declared blocks and items (only when we have the full view).
    if check_own_ids && check_files {
        for block in &content.blocks {
            if fluid_world_blocks.contains(&block.id) {
                continue;
            }
            let Some((ns, path)) = block.id.split_once(':') else {
                continue;
            };
            let decl_file = format!("data/{ns}/horizon/block/{path}.json");

            if block.properties.render_shape != Some(RenderShape::Invisible) {
                let expected = format!("assets/{ns}/blockstates/{path}.json");
                if !file_set.contains(expected.as_str()) {
                    report.error(
                        &decl_file,
                        format!(
                            "block {} has no blockstate file (expected {expected}). Add the file or set properties.render_shape to \"INVISIBLE\".",
                            block.id
                        ),
                    );
                }
            }

            let loot = format!("data/{ns}/loot_table/blocks/{path}.json");
            if !file_set.contains(loot.as_str()) {
                report.warn(
                    &decl_file,
                    format!(
                        "no local loot table found for block {} (add {loot} if the block needs its own drops)",
                        block.id
                    ),
                );
            }

            let lang_key = format!("block.{ns}.{path}");
            if !lang_keys
                .get(ns)
                .is_some_and(|keys| keys.contains(&lang_key))
            {
                report.warn(
                    &decl_file,
                    format!(
                        "no name {lang_key:?} found in assets/{ns}/lang/en_us.json for block {}",
                        block.id
                    ),
                );
            }

            if block.item {
                let item_def = format!("assets/{ns}/items/{path}.json");
                if !file_set.contains(item_def.as_str()) {
                    report.warn(
                        &decl_file,
                        format!(
                            "no item definition found for block item {} (add {item_def} if the item needs its own model)",
                            block.id
                        ),
                    );
                }
            }
        }

        for item in &content.items {
            let Some((ns, path)) = item.id.split_once(':') else {
                continue;
            };
            let decl_file = format!("data/{ns}/horizon/item/{path}.json");
            // Fluid buckets are synthesized from `data/<ns>/horizon/fluid/`; attribute warnings
            // to the item declaration path if present, otherwise the item id.
            let source_file = if file_set.contains(decl_file.as_str()) {
                decl_file
            } else {
                item.id.clone()
            };

            let item_def = format!("assets/{ns}/items/{path}.json");
            if !file_set.contains(item_def.as_str()) {
                report.warn(
                    &source_file,
                    format!(
                        "no item definition found for item {} (add {item_def} if the item needs its own model)",
                        item.id
                    ),
                );
            }

            let item_key = format!("item.{ns}.{path}");
            let block_key = format!("block.{ns}.{path}");
            let has_name = lang_keys.get(ns).is_some_and(|keys| {
                keys.contains(&item_key) || (item.block.is_some() && keys.contains(&block_key))
            });
            if !has_name {
                report.warn(
                    &source_file,
                    format!(
                        "no name {item_key:?} found in assets/{ns}/lang/en_us.json for item {}",
                        item.id
                    ),
                );
            }
        }
    }

    Ok(report)
}

fn strip_bom(bytes: &[u8]) -> Result<&str, String> {
    let text = std::str::from_utf8(bytes).map_err(|e| format!("not valid UTF-8: {e}"))?;
    Ok(text.strip_prefix('\u{feff}').unwrap_or(text))
}

fn parse_json(bytes: &[u8]) -> Result<Value, String> {
    let text = strip_bom(bytes)?;
    serde_json::from_str(text).map_err(|e| e.to_string())
}

/// Reads the first JSON value from `bytes`, leaving trailing input unread, matching the game's
/// model decoder (`horizon_assets::model::CuboidModel::from_json`).
fn parse_first_json(bytes: &[u8]) -> Result<Value, String> {
    let text = strip_bom(bytes)?;
    serde_json::Deserializer::from_str(text)
        .into_iter::<Value>()
        .next()
        .ok_or_else(|| "empty model input".to_owned())?
        .map_err(|e| e.to_string())
}

fn split_id(raw: &str) -> (&str, &str) {
    raw.split_once(':').unwrap_or(("minecraft", raw))
}

fn is_owned(ns: &str, owned: &[String]) -> bool {
    owned.iter().any(|o| o == ns)
}

fn check_model_ref(
    file: &str,
    field: &str,
    raw: &str,
    owned: &[String],
    file_set: &BTreeSet<&str>,
    check_files: bool,
    report: &mut Report,
) {
    if !check_files || raw.is_empty() {
        return;
    }
    let (ns, path) = split_id(raw);
    if !is_owned(ns, owned) {
        return;
    }
    let expected = format!("assets/{ns}/models/{path}.json");
    if !file_set.contains(expected.as_str()) {
        report.error(
            file,
            format!(
                "the model {raw} at {field} is not a file of this mod (expected {expected}). Add the file or fix the id."
            ),
        );
    }
}

fn check_texture_ref(
    file: &str,
    field: &str,
    raw: &str,
    owned: &[String],
    file_set: &BTreeSet<&str>,
    check_files: bool,
    severity: Severity,
    report: &mut Report,
) {
    if !check_files || raw.is_empty() || raw.starts_with('#') {
        return;
    }
    let (ns, path) = split_id(raw);
    if !is_owned(ns, owned) {
        return;
    }
    let expected = format!("assets/{ns}/textures/{path}.png");
    if !file_set.contains(expected.as_str()) {
        report.push(
            severity,
            file,
            format!(
                "the texture {raw} at {field} is not a file of this mod (expected {expected}). Add the file or fix the id."
            ),
        );
    }
}

fn check_blockstate(
    file: &str,
    val: &Value,
    owned: &[String],
    file_set: &BTreeSet<&str>,
    check_files: bool,
    report: &mut Report,
) {
    let Some(obj) = val.as_object() else {
        report.error(file, "blockstate root must be a JSON object");
        return;
    };
    if let Some(variants) = obj.get("variants").and_then(Value::as_object) {
        for (variant, entry) in variants {
            let prefix = format!("variants[{variant:?}]");
            check_variant_entry(file, &prefix, entry, owned, file_set, check_files, report);
        }
    }
    if let Some(multipart) = obj.get("multipart").and_then(Value::as_array) {
        for (i, part) in multipart.iter().enumerate() {
            if let Some(apply) = part.get("apply") {
                let prefix = format!("multipart[{i}].apply");
                check_variant_entry(file, &prefix, apply, owned, file_set, check_files, report);
            }
        }
    }
}

fn check_variant_entry(
    file: &str,
    prefix: &str,
    entry: &Value,
    owned: &[String],
    file_set: &BTreeSet<&str>,
    check_files: bool,
    report: &mut Report,
) {
    match entry {
        Value::Object(map) => {
            if let Some(model) = map.get("model").and_then(Value::as_str) {
                check_model_ref(
                    file,
                    &format!("{prefix}.model"),
                    model,
                    owned,
                    file_set,
                    check_files,
                    report,
                );
            }
        }
        Value::Array(arr) => {
            for (i, item) in arr.iter().enumerate() {
                if let Some(model) = item.get("model").and_then(Value::as_str) {
                    check_model_ref(
                        file,
                        &format!("{prefix}[{i}].model"),
                        model,
                        owned,
                        file_set,
                        check_files,
                        report,
                    );
                }
            }
        }
        _ => {}
    }
}

fn check_model(
    file: &str,
    val: &Value,
    owned: &[String],
    file_set: &BTreeSet<&str>,
    check_files: bool,
    report: &mut Report,
) {
    let Some(obj) = val.as_object() else {
        report.error(file, "model root must be a JSON object");
        return;
    };
    check_model_object(file, "", obj, owned, file_set, check_files, report);
}

fn check_model_object(
    file: &str,
    prefix: &str,
    obj: &serde_json::Map<String, Value>,
    owned: &[String],
    file_set: &BTreeSet<&str>,
    check_files: bool,
    report: &mut Report,
) {
    let field_name = |name: &str| {
        if prefix.is_empty() {
            name.to_owned()
        } else {
            format!("{prefix}.{name}")
        }
    };

    if let Some(parent) = obj.get("parent").and_then(Value::as_str) {
        check_model_ref(
            file,
            &field_name("parent"),
            parent,
            owned,
            file_set,
            check_files,
            report,
        );
    }

    // Inline `neoforge:composite` children may override texture slots defined on the parent object.
    let mut overridden_slots = BTreeSet::new();
    let is_composite = obj
        .get("loader")
        .and_then(Value::as_str)
        .is_some_and(|l| l == "neoforge:composite");
    if is_composite && let Some(children) = obj.get("children").and_then(Value::as_object) {
        for child in children.values() {
            if let Some(textures) = child.get("textures").and_then(Value::as_object) {
                for (slot, tex) in textures {
                    if tex.as_str().is_some_and(|s| !s.is_empty()) {
                        overridden_slots.insert(slot.clone());
                    }
                }
            }
        }
    }

    if let Some(textures) = obj.get("textures").and_then(Value::as_object) {
        for (slot, tex) in textures {
            if let Some(raw) = tex.as_str() {
                let severity = if overridden_slots.contains(slot) {
                    Severity::Warning
                } else {
                    Severity::Error
                };
                check_texture_ref(
                    file,
                    &format!("{}[{slot:?}]", field_name("textures")),
                    raw,
                    owned,
                    file_set,
                    check_files,
                    severity,
                    report,
                );
            }
        }
    }

    if is_composite && let Some(children) = obj.get("children").and_then(Value::as_object) {
        for (child_name, child) in children {
            if let Some(child_obj) = child.as_object() {
                let child_prefix = format!("{}[{child_name:?}]", field_name("children"));
                check_model_object(
                    file,
                    &child_prefix,
                    child_obj,
                    owned,
                    file_set,
                    check_files,
                    report,
                );
            }
        }
    }
}

fn check_item_definition(
    file: &str,
    val: &Value,
    owned: &[String],
    file_set: &BTreeSet<&str>,
    check_files: bool,
    report: &mut Report,
) {
    let Some(obj) = val.as_object() else {
        report.error(file, "item definition root must be a JSON object");
        return;
    };
    if let Some(model) = obj.get("model") {
        walk_item_model_node(file, "model", model, owned, file_set, check_files, report);
    }
}

fn walk_item_model_node(
    file: &str,
    prefix: &str,
    node: &Value,
    owned: &[String],
    file_set: &BTreeSet<&str>,
    check_files: bool,
    report: &mut Report,
) {
    let Some(obj) = node.as_object() else {
        return;
    };
    if let Some(model) = obj.get("model").and_then(Value::as_str) {
        check_model_ref(
            file,
            &format!("{prefix}.model"),
            model,
            owned,
            file_set,
            check_files,
            report,
        );
    }
    if let Some(base) = obj.get("base").and_then(Value::as_str) {
        check_model_ref(
            file,
            &format!("{prefix}.base"),
            base,
            owned,
            file_set,
            check_files,
            report,
        );
    }
    if let Some(models) = obj.get("models").and_then(Value::as_array) {
        for (i, child) in models.iter().enumerate() {
            walk_item_model_node(
                file,
                &format!("{prefix}.models[{i}]"),
                child,
                owned,
                file_set,
                check_files,
                report,
            );
        }
    }
    for key in ["on_true", "on_false", "fallback"] {
        if let Some(child) = obj.get(key) {
            walk_item_model_node(
                file,
                &format!("{prefix}.{key}"),
                child,
                owned,
                file_set,
                check_files,
                report,
            );
        }
    }
    for list_key in ["cases", "entries"] {
        if let Some(items) = obj.get(list_key).and_then(Value::as_array) {
            for (i, item) in items.iter().enumerate() {
                if let Some(child) = item.get("model") {
                    walk_item_model_node(
                        file,
                        &format!("{prefix}.{list_key}[{i}].model"),
                        child,
                        owned,
                        file_set,
                        check_files,
                        report,
                    );
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn check_recipe(
    file: &str,
    val: &Value,
    owned: &[String],
    declared_items: &BTreeSet<String>,
    file_set: &BTreeSet<&str>,
    check_own_ids: bool,
    check_files: bool,
    severity: Severity,
    report: &mut Report,
) {
    let Some(obj) = val.as_object() else {
        report.error(file, "recipe root must be a JSON object");
        return;
    };
    if let Some(key) = obj.get("key").and_then(Value::as_object) {
        for (k, ingredient) in key {
            walk_ingredient(
                file,
                &format!("key[{k:?}]"),
                ingredient,
                owned,
                declared_items,
                file_set,
                check_own_ids,
                check_files,
                severity,
                report,
            );
        }
    }
    if let Some(ingredients) = obj.get("ingredients").and_then(Value::as_array) {
        for (i, ingredient) in ingredients.iter().enumerate() {
            walk_ingredient(
                file,
                &format!("ingredients[{i}]"),
                ingredient,
                owned,
                declared_items,
                file_set,
                check_own_ids,
                check_files,
                severity,
                report,
            );
        }
    }
    for field in [
        "ingredient",
        "template",
        "base",
        "addition",
        "material",
        "input",
    ] {
        if let Some(ingredient) = obj.get(field) {
            walk_ingredient(
                file,
                field,
                ingredient,
                owned,
                declared_items,
                file_set,
                check_own_ids,
                check_files,
                severity,
                report,
            );
        }
    }
    if let Some(result) = obj.get("result") {
        match result {
            Value::String(id) => check_declared_id(
                file,
                "result",
                id,
                "item",
                owned,
                declared_items,
                check_own_ids,
                severity,
                report,
            ),
            Value::Object(map) => {
                if let Some(id) = map.get("id").and_then(Value::as_str) {
                    check_declared_id(
                        file,
                        "result.id",
                        id,
                        "item",
                        owned,
                        declared_items,
                        check_own_ids,
                        severity,
                        report,
                    );
                } else if let Some(id) = map.get("item").and_then(Value::as_str) {
                    check_declared_id(
                        file,
                        "result.item",
                        id,
                        "item",
                        owned,
                        declared_items,
                        check_own_ids,
                        severity,
                        report,
                    );
                }
            }
            _ => {}
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn walk_ingredient(
    file: &str,
    field: &str,
    val: &Value,
    owned: &[String],
    declared_items: &BTreeSet<String>,
    file_set: &BTreeSet<&str>,
    check_own_ids: bool,
    check_files: bool,
    severity: Severity,
    report: &mut Report,
) {
    match val {
        Value::String(raw) => {
            if let Some(tag) = raw.strip_prefix('#') {
                check_tag_file_ref(
                    file,
                    field,
                    tag,
                    "item",
                    owned,
                    file_set,
                    check_files,
                    severity,
                    report,
                );
            } else {
                check_declared_id(
                    file,
                    field,
                    raw,
                    "item",
                    owned,
                    declared_items,
                    check_own_ids,
                    severity,
                    report,
                );
            }
        }
        Value::Array(arr) => {
            for (i, entry) in arr.iter().enumerate() {
                walk_ingredient(
                    file,
                    &format!("{field}[{i}]"),
                    entry,
                    owned,
                    declared_items,
                    file_set,
                    check_own_ids,
                    check_files,
                    severity,
                    report,
                );
            }
        }
        Value::Object(obj) => {
            let kind = obj
                .get("neoforge:ingredient_type")
                .or_else(|| obj.get("type"))
                .and_then(Value::as_str);
            match kind {
                Some("neoforge:compound" | "neoforge:intersection") => {
                    // Match the game's loader: read `ingredients` only when `children` is absent.
                    if let Some(children) = obj.get("children") {
                        walk_ingredient(
                            file,
                            &format!("{field}.children"),
                            children,
                            owned,
                            declared_items,
                            file_set,
                            check_own_ids,
                            check_files,
                            severity,
                            report,
                        );
                    } else if let Some(ingredients) = obj.get("ingredients") {
                        walk_ingredient(
                            file,
                            &format!("{field}.ingredients"),
                            ingredients,
                            owned,
                            declared_items,
                            file_set,
                            check_own_ids,
                            check_files,
                            severity,
                            report,
                        );
                    }
                }
                Some("neoforge:difference") => {
                    for part in ["base", "subtracted"] {
                        if let Some(v) = obj.get(part) {
                            walk_ingredient(
                                file,
                                &format!("{field}.{part}"),
                                v,
                                owned,
                                declared_items,
                                file_set,
                                check_own_ids,
                                check_files,
                                severity,
                                report,
                            );
                        }
                    }
                }
                Some("neoforge:custom_display") => {
                    if let Some(base) = obj.get("base") {
                        walk_ingredient(
                            file,
                            &format!("{field}.base"),
                            base,
                            owned,
                            declared_items,
                            file_set,
                            check_own_ids,
                            check_files,
                            severity,
                            report,
                        );
                    }
                }
                Some("neoforge:components") => {
                    if let Some(items) = obj.get("items") {
                        walk_ingredient(
                            file,
                            &format!("{field}.items"),
                            items,
                            owned,
                            declared_items,
                            file_set,
                            check_own_ids,
                            check_files,
                            severity,
                            report,
                        );
                    }
                }
                Some("neoforge:block_tag") => {
                    if let Some(tag) = obj.get("tag").and_then(Value::as_str) {
                        let tag = tag.strip_prefix('#').unwrap_or(tag);
                        check_tag_file_ref(
                            file,
                            &format!("{field}.tag"),
                            tag,
                            "block",
                            owned,
                            file_set,
                            check_files,
                            severity,
                            report,
                        );
                    }
                }
                Some(_) => {
                    // Custom ingredient kinds are resolved by code at load time.
                }
                None => {
                    if let Some(item) = obj.get("item") {
                        walk_ingredient(
                            file,
                            &format!("{field}.item"),
                            item,
                            owned,
                            declared_items,
                            file_set,
                            check_own_ids,
                            check_files,
                            severity,
                            report,
                        );
                    }
                    if let Some(tag) = obj.get("tag").and_then(Value::as_str) {
                        let tag = tag.strip_prefix('#').unwrap_or(tag);
                        check_tag_file_ref(
                            file,
                            &format!("{field}.tag"),
                            tag,
                            "item",
                            owned,
                            file_set,
                            check_files,
                            severity,
                            report,
                        );
                    }
                }
            }
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn check_tag(
    file: &str,
    tag_rest: &str,
    val: &Value,
    owned: &[String],
    declared_blocks: &BTreeSet<String>,
    declared_items: &BTreeSet<String>,
    declared_fluids: &BTreeSet<String>,
    declared_entity_types: &BTreeSet<String>,
    file_set: &BTreeSet<&str>,
    check_own_ids: bool,
    check_files: bool,
    report: &mut Report,
) {
    let Some(obj) = val.as_object() else {
        report.error(file, "tag root must be a JSON object");
        return;
    };

    // Direct ids are checked only in known registry tag folders; nested `#tag` references are
    // checked in those plus `worldgen/biome` and `worldgen/structure`. Other folders (such as
    // mod-declared registries whose folder may contain slashes) are skipped to avoid guessing.
    let (folder, direct_check): (&str, Option<(&str, &BTreeSet<String>)>) =
        if tag_rest.starts_with("block/") {
            ("block", Some(("block", declared_blocks)))
        } else if tag_rest.starts_with("item/") {
            ("item", Some(("item", declared_items)))
        } else if tag_rest.starts_with("fluid/") {
            ("fluid", Some(("fluid", declared_fluids)))
        } else if tag_rest.starts_with("entity_type/") {
            ("entity_type", Some(("entity_type", declared_entity_types)))
        } else if tag_rest.starts_with("worldgen/biome/") {
            ("worldgen/biome", None)
        } else if tag_rest.starts_with("worldgen/structure/") {
            ("worldgen/structure", None)
        } else {
            return;
        };

    let Some(values) = obj.get("values").and_then(Value::as_array) else {
        return;
    };
    for (i, entry) in values.iter().enumerate() {
        let (field, raw, required) = match entry {
            Value::String(s) => (format!("values[{i}]"), s.as_str(), true),
            Value::Object(map) => {
                let required = map.get("required").and_then(Value::as_bool).unwrap_or(true);
                let Some(id) = map.get("id").and_then(Value::as_str) else {
                    continue;
                };
                (format!("values[{i}].id"), id, required)
            }
            _ => continue,
        };
        if !required {
            continue;
        }
        if let Some(tag_ref) = raw.strip_prefix('#') {
            check_tag_file_ref(
                file,
                &field,
                tag_ref,
                folder,
                owned,
                file_set,
                check_files,
                Severity::Error,
                report,
            );
        } else if let Some((kind_label, declared)) = direct_check {
            check_declared_id(
                file,
                &field,
                raw,
                kind_label,
                owned,
                declared,
                check_own_ids,
                Severity::Error,
                report,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn check_loot_table(
    file: &str,
    val: &Value,
    owned: &[String],
    declared_blocks: &BTreeSet<String>,
    declared_items: &BTreeSet<String>,
    file_set: &BTreeSet<&str>,
    check_own_ids: bool,
    check_files: bool,
    report: &mut Report,
) {
    let Some(obj) = val.as_object() else {
        report.error(file, "loot table root must be a JSON object");
        return;
    };
    if let Some(conds) = obj.get("conditions").and_then(Value::as_array) {
        for (i, cond) in conds.iter().enumerate() {
            walk_loot_condition(
                file,
                &format!("conditions[{i}]"),
                cond,
                owned,
                declared_blocks,
                check_own_ids,
                report,
            );
        }
    }
    if let Some(pools) = obj.get("pools").and_then(Value::as_array) {
        for (pi, pool) in pools.iter().enumerate() {
            let Some(pool_obj) = pool.as_object() else {
                continue;
            };
            if let Some(cond) = pool_obj.get("condition") {
                walk_loot_condition(
                    file,
                    &format!("pools[{pi}].condition"),
                    cond,
                    owned,
                    declared_blocks,
                    check_own_ids,
                    report,
                );
            }
            if let Some(conds) = pool_obj.get("conditions").and_then(Value::as_array) {
                for (ci, cond) in conds.iter().enumerate() {
                    walk_loot_condition(
                        file,
                        &format!("pools[{pi}].conditions[{ci}]"),
                        cond,
                        owned,
                        declared_blocks,
                        check_own_ids,
                        report,
                    );
                }
            }
            if let Some(entries) = pool_obj.get("entries").and_then(Value::as_array) {
                for (ei, entry) in entries.iter().enumerate() {
                    walk_loot_entry(
                        file,
                        &format!("pools[{pi}].entries[{ei}]"),
                        entry,
                        owned,
                        declared_blocks,
                        declared_items,
                        file_set,
                        check_own_ids,
                        check_files,
                        report,
                    );
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn walk_loot_entry(
    file: &str,
    prefix: &str,
    entry: &Value,
    owned: &[String],
    declared_blocks: &BTreeSet<String>,
    declared_items: &BTreeSet<String>,
    file_set: &BTreeSet<&str>,
    check_own_ids: bool,
    check_files: bool,
    report: &mut Report,
) {
    let Some(obj) = entry.as_object() else {
        return;
    };
    let entry_type = obj.get("type").and_then(Value::as_str).unwrap_or("");
    let (_, short_type) = split_id(entry_type);
    match short_type {
        "item" => {
            if let Some(name) = obj.get("name").and_then(Value::as_str) {
                check_declared_id(
                    file,
                    &format!("{prefix}.name"),
                    name,
                    "item",
                    owned,
                    declared_items,
                    check_own_ids,
                    Severity::Error,
                    report,
                );
            }
        }
        "tag" => {
            if let Some(name) = obj.get("name").and_then(Value::as_str) {
                let tag = name.strip_prefix('#').unwrap_or(name);
                check_tag_file_ref(
                    file,
                    &format!("{prefix}.name"),
                    tag,
                    "item",
                    owned,
                    file_set,
                    check_files,
                    Severity::Error,
                    report,
                );
            }
        }
        "loot_table" => {
            if check_files && let Some(value) = obj.get("value").and_then(Value::as_str) {
                let (ns, path) = split_id(value);
                if is_owned(ns, owned) {
                    let expected = format!("data/{ns}/loot_table/{path}.json");
                    if !file_set.contains(expected.as_str()) {
                        report.error(
                            file,
                            format!(
                                "the loot table {value} at {prefix}.value is not a file of this mod (expected {expected}). Add the file or fix the id."
                            ),
                        );
                    }
                }
            }
        }
        _ => {}
    }

    if let Some(cond) = obj.get("condition") {
        walk_loot_condition(
            file,
            &format!("{prefix}.condition"),
            cond,
            owned,
            declared_blocks,
            check_own_ids,
            report,
        );
    }
    if let Some(conds) = obj.get("conditions").and_then(Value::as_array) {
        for (ci, cond) in conds.iter().enumerate() {
            walk_loot_condition(
                file,
                &format!("{prefix}.conditions[{ci}]"),
                cond,
                owned,
                declared_blocks,
                check_own_ids,
                report,
            );
        }
    }
    if let Some(children) = obj.get("children").and_then(Value::as_array) {
        for (ci, child) in children.iter().enumerate() {
            walk_loot_entry(
                file,
                &format!("{prefix}.children[{ci}]"),
                child,
                owned,
                declared_blocks,
                declared_items,
                file_set,
                check_own_ids,
                check_files,
                report,
            );
        }
    }
}

fn walk_loot_condition(
    file: &str,
    prefix: &str,
    cond: &Value,
    owned: &[String],
    declared_blocks: &BTreeSet<String>,
    check_own_ids: bool,
    report: &mut Report,
) {
    let Some(obj) = cond.as_object() else {
        return;
    };
    if let Some(block) = obj.get("block").and_then(Value::as_str) {
        check_declared_id(
            file,
            &format!("{prefix}.block"),
            block,
            "block",
            owned,
            declared_blocks,
            check_own_ids,
            Severity::Error,
            report,
        );
    }
    if let Some(term) = obj.get("term") {
        walk_loot_condition(
            file,
            &format!("{prefix}.term"),
            term,
            owned,
            declared_blocks,
            check_own_ids,
            report,
        );
    }
    if let Some(terms) = obj.get("terms").and_then(Value::as_array) {
        for (i, term) in terms.iter().enumerate() {
            walk_loot_condition(
                file,
                &format!("{prefix}.terms[{i}]"),
                term,
                owned,
                declared_blocks,
                check_own_ids,
                report,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn check_tag_file_ref(
    file: &str,
    field: &str,
    raw: &str,
    folder: &str,
    owned: &[String],
    file_set: &BTreeSet<&str>,
    check_files: bool,
    severity: Severity,
    report: &mut Report,
) {
    if !check_files || raw.is_empty() {
        return;
    }
    let (ns, path) = split_id(raw);
    if !is_owned(ns, owned) {
        return;
    }
    let expected = format!("data/{ns}/tags/{folder}/{path}.json");
    if !file_set.contains(expected.as_str()) {
        report.push(
            severity,
            file,
            format!(
                "the tag #{raw} at {field} is not a file of this mod (expected {expected}). Add the file or fix the id."
            ),
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn check_declared_id(
    file: &str,
    field: &str,
    raw: &str,
    kind: &str,
    owned: &[String],
    declared: &BTreeSet<String>,
    check_own_ids: bool,
    severity: Severity,
    report: &mut Report,
) {
    if !check_own_ids || raw.is_empty() {
        return;
    }
    let (ns, path) = split_id(raw);
    if !is_owned(ns, owned) {
        return;
    }
    let canonical = format!("{ns}:{path}");
    if declared.contains(&canonical) {
        return;
    }
    let mut msg = format!("the {kind} {canonical} at {field} is not declared by this mod");
    if declared.is_empty() {
        msg.push_str(&format!(" (this mod declares no {kind}s)"));
    } else {
        let preview: Vec<&str> = declared.iter().take(8).map(String::as_str).collect();
        let more = if declared.len() > preview.len() {
            format!(", ... ({} total)", declared.len())
        } else {
            String::new()
        };
        msg.push_str(&format!(" (declared: {}{more})", preview.join(", ")));
        if let Some(suggestion) = nearest_id(&canonical, declared) {
            msg.push_str(&format!(". Did you mean {suggestion}?"));
        }
    }
    report.push(severity, file, msg);
}

fn nearest_id<'a>(target: &str, candidates: &'a BTreeSet<String>) -> Option<&'a str> {
    let target_path = target.split_once(':').map_or(target, |(_, p)| p);
    let max_dist = (target_path.len() / 2).max(3);
    candidates
        .iter()
        .map(|cand| {
            let cand_path = cand.split_once(':').map_or(cand.as_str(), |(_, p)| p);
            let dist = levenshtein(target_path, cand_path);
            (dist, cand.as_str())
        })
        .filter(|(dist, _)| *dist <= max_dist)
        .min_by_key(|(dist, cand)| (*dist, *cand))
        .map(|(_, cand)| cand)
}

fn levenshtein(a: &str, b: &str) -> usize {
    let b_chars: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b_chars.len()).collect();
    let mut curr = vec![0; b_chars.len() + 1];
    for (i, ca) in a.chars().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in b_chars.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b_chars.len()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;

    fn write_mod(dir: &Path, manifest: &str, files: &[(&str, &[u8])]) -> (Manifest, Content) {
        fs::write(dir.join("horizon-mod.toml"), manifest).unwrap();
        for (rel, body) in files {
            let path = dir.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, body).unwrap();
        }
        let manifest = Manifest::parse(manifest).unwrap();
        let content = Content::read(dir, &manifest).unwrap();
        (manifest, content)
    }

    const BASE_MANIFEST: &str = "\
id = \"glow\"
name = \"Glow\"
version = \"0.1.0\"
api = \"0.2\"
side = \"both\"
capabilities = [\"registries\"]
";

    fn complete_mod_files() -> Vec<(&'static str, &'static [u8])> {
        vec![
            (
                "data/glow/horizon/block/glow_stone.json",
                br#"{"template": "minecraft:stone"}"#,
            ),
            (
                "data/glow/horizon/item/glow_shard.json",
                br#"{"template": "minecraft:diamond"}"#,
            ),
            (
                "assets/glow/blockstates/glow_stone.json",
                br#"{"variants": {"": {"model": "glow:block/glow_stone"}}}"#,
            ),
            (
                "assets/glow/models/block/glow_stone.json",
                br#"{"parent": "minecraft:block/cube_all", "textures": {"all": "glow:block/glow_stone"}}"#,
            ),
            (
                "assets/glow/textures/block/glow_stone.png",
                b"\x89PNG\r\n\x1a\n",
            ),
            (
                "assets/glow/items/glow_stone.json",
                br#"{"model": {"type": "minecraft:model", "model": "glow:block/glow_stone"}}"#,
            ),
            (
                "assets/glow/items/glow_shard.json",
                br#"{"model": {"type": "minecraft:model", "model": "minecraft:item/diamond"}}"#,
            ),
            (
                "assets/glow/lang/en_us.json",
                br#"{"block.glow.glow_stone": "Glow Stone", "item.glow.glow_shard": "Glow Shard"}"#,
            ),
            (
                "data/glow/loot_table/blocks/glow_stone.json",
                br#"{"type": "minecraft:block", "pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "glow:glow_stone"}]}]}"#,
            ),
            (
                "data/glow/recipe/glow_stone.json",
                br#"{"type": "minecraft:crafting_shaped", "pattern": ["SS"], "key": {"S": "glow:glow_shard"}, "result": {"id": "glow:glow_stone"}}"#,
            ),
            (
                "data/minecraft/tags/block/mineable/pickaxe.json",
                br#"{"values": ["glow:glow_stone"]}"#,
            ),
        ]
    }

    #[test]
    fn valid_content_mod_passes_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let (manifest, content) = write_mod(dir.path(), BASE_MANIFEST, &complete_mod_files());
        let report = check(&content, &manifest).unwrap();
        assert!(
            report.is_empty(),
            "unexpected findings: {:?}",
            report.findings
        );
    }

    #[test]
    fn reports_missing_texture_with_file_field_and_expected_path() {
        let dir = tempfile::tempdir().unwrap();
        let mut files = complete_mod_files();
        files.retain(|(p, _)| *p != "assets/glow/textures/block/glow_stone.png");
        let (manifest, content) = write_mod(dir.path(), BASE_MANIFEST, &files);
        let report = check(&content, &manifest).unwrap();
        let errors: Vec<_> = report.errors().collect();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].file, "assets/glow/models/block/glow_stone.json");
        assert!(
            errors[0].message.contains(r#"textures["all"]"#),
            "{}",
            errors[0]
        );
        assert!(
            errors[0]
                .message
                .contains("assets/glow/textures/block/glow_stone.png"),
            "{}",
            errors[0]
        );
    }

    #[test]
    fn reports_missing_blockstate_model_and_model_parent() {
        let dir = tempfile::tempdir().unwrap();
        let mut files = complete_mod_files();
        for (p, body) in &mut files {
            if *p == "assets/glow/blockstates/glow_stone.json" {
                *body = br#"{"variants": {"": {"model": "glow:block/missing_model"}}}"#;
            }
            if *p == "assets/glow/models/block/glow_stone.json" {
                *body = br#"{"parent": "glow:block/missing_parent", "textures": {"all": "glow:block/glow_stone"}}"#;
            }
        }
        let (manifest, content) = write_mod(dir.path(), BASE_MANIFEST, &files);
        let report = check(&content, &manifest).unwrap();
        let errors: Vec<_> = report.errors().collect();
        assert_eq!(errors.len(), 2, "{errors:?}");
        assert!(errors.iter().any(|e| {
            e.file == "assets/glow/blockstates/glow_stone.json"
                && e.message.contains(r#"variants[""].model"#)
                && e.message
                    .contains("assets/glow/models/block/missing_model.json")
        }));
        assert!(errors.iter().any(|e| {
            e.file == "assets/glow/models/block/glow_stone.json"
                && e.message.contains("parent")
                && e.message
                    .contains("assets/glow/models/block/missing_parent.json")
        }));
    }

    #[test]
    fn reports_undeclared_recipe_item_with_suggestion_and_ignores_external_ids() {
        let dir = tempfile::tempdir().unwrap();
        let mut files = complete_mod_files();
        for (p, body) in &mut files {
            if *p == "data/glow/recipe/glow_stone.json" {
                *body = br#"{
                    "type": "minecraft:crafting_shaped",
                    "pattern": ["SE"],
                    "key": {"S": "glow:glow_shrad", "E": "other_mod:essence"},
                    "result": {"id": "minecraft:stone"}
                }"#;
            }
        }
        let (manifest, content) = write_mod(dir.path(), BASE_MANIFEST, &files);
        let report = check(&content, &manifest).unwrap();
        let errors: Vec<_> = report.errors().collect();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].file, "data/glow/recipe/glow_stone.json");
        assert!(errors[0].message.contains(r#"key["S"]"#), "{}", errors[0]);
        assert!(
            errors[0].message.contains("Did you mean glow:glow_shard?"),
            "{}",
            errors[0]
        );
    }

    #[test]
    fn reports_broken_tag_entry_and_missing_nested_tag_and_skips_custom_registry_tag_folders() {
        let dir = tempfile::tempdir().unwrap();
        let mut files = complete_mod_files();
        files.push((
            "data/glow/tags/block/bright.json",
            br##"{"values": [{"id": "glow:nope"}, "#glow:missing_sub"]}"##,
        ));
        files.push((
            "data/glow/tags/custom_mod/custom_reg/anything.json",
            br##"{"values": ["glow:unverified", "#glow:also_unverified"]}"##,
        ));
        let (manifest, content) = write_mod(dir.path(), BASE_MANIFEST, &files);
        let report = check(&content, &manifest).unwrap();
        let errors: Vec<_> = report.errors().collect();
        assert_eq!(errors.len(), 2, "{errors:?}");
        assert!(errors.iter().any(|e| {
            e.file == "data/glow/tags/block/bright.json"
                && e.message.contains("values[0].id")
                && e.message.contains("glow:nope")
        }));
        assert!(errors.iter().any(|e| {
            e.file == "data/glow/tags/block/bright.json"
                && e.message.contains("values[1]")
                && e.message.contains("data/glow/tags/block/missing_sub.json")
        }));
    }

    #[test]
    fn reports_undeclared_loot_table_item_and_block() {
        let dir = tempfile::tempdir().unwrap();
        let mut files = complete_mod_files();
        for (p, body) in &mut files {
            if *p == "data/glow/loot_table/blocks/glow_stone.json" {
                *body = br#"{
                    "type": "minecraft:block",
                    "pools": [{
                        "rolls": 1,
                        "conditions": [{"condition": "minecraft:block_state_property", "block": "glow:no_block"}],
                        "entries": [{"type": "minecraft:item", "name": "glow:no_item"}]
                    }]
                }"#;
            }
        }
        let (manifest, content) = write_mod(dir.path(), BASE_MANIFEST, &files);
        let report = check(&content, &manifest).unwrap();
        let errors: Vec<_> = report.errors().collect();
        assert_eq!(errors.len(), 2, "{errors:?}");
        assert!(
            errors
                .iter()
                .any(|e| e.message.contains("pools[0].conditions[0].block"))
        );
        assert!(
            errors
                .iter()
                .any(|e| e.message.contains("pools[0].entries[0].name"))
        );
    }

    #[test]
    fn missing_blockstate_is_error_unless_invisible() {
        let dir = tempfile::tempdir().unwrap();
        let mut files = complete_mod_files();
        files.retain(|(p, _)| *p != "assets/glow/blockstates/glow_stone.json");
        let (manifest, content) = write_mod(dir.path(), BASE_MANIFEST, &files);
        let report = check(&content, &manifest).unwrap();
        assert!(report.errors().any(|e| {
            e.file == "data/glow/horizon/block/glow_stone.json"
                && e.message
                    .contains("assets/glow/blockstates/glow_stone.json")
        }));

        // Invisible render shape needs no blockstate.
        let dir2 = tempfile::tempdir().unwrap();
        for (p, body) in &mut files {
            if *p == "data/glow/horizon/block/glow_stone.json" {
                *body = br#"{"template": "minecraft:stone", "properties": {"render_shape": "INVISIBLE"}}"#;
            }
        }
        let (manifest2, content2) = write_mod(dir2.path(), BASE_MANIFEST, &files);
        let report2 = check(&content2, &manifest2).unwrap();
        assert!(!report2.has_errors(), "{:?}", report2.findings);
    }

    #[test]
    fn warns_for_missing_loot_table_lang_item_def_and_client_side() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = "\
id = \"glow\"
name = \"Glow\"
version = \"0.1.0\"
api = \"0.2\"
capabilities = [\"registries\"]
";
        let mut files = complete_mod_files();
        files.retain(|(p, _)| {
            *p != "data/glow/loot_table/blocks/glow_stone.json"
                && *p != "assets/glow/lang/en_us.json"
                && *p != "assets/glow/items/glow_shard.json"
        });
        let (manifest, content) = write_mod(dir.path(), manifest, &files);
        let report = check(&content, &manifest).unwrap();
        assert!(!report.has_errors(), "{:?}", report.findings);
        assert!(
            report
                .warnings()
                .any(|w| w.file == "horizon-mod.toml" && w.message.contains("side = \"both\""))
        );
        assert!(
            report
                .warnings()
                .any(|w| w.message.contains("no local loot table"))
        );
        assert!(report.warnings().any(|w| w.message.contains("en_us.json")));
        assert!(
            report
                .warnings()
                .any(|w| w.message.contains("no item definition"))
        );
    }

    #[test]
    fn composite_child_override_downgrades_missing_parent_texture_to_warning() {
        let dir = tempfile::tempdir().unwrap();
        let mut files = complete_mod_files();
        for (p, body) in &mut files {
            if *p == "assets/glow/models/block/glow_stone.json" {
                *body = br#"{
                    "loader": "neoforge:composite",
                    "textures": {"all": "glow:block/missing_parent_tex"},
                    "children": {
                        "part": {"textures": {"all": "glow:block/glow_stone"}}
                    }
                }"#;
            }
        }
        let (manifest, content) = write_mod(dir.path(), BASE_MANIFEST, &files);
        let report = check(&content, &manifest).unwrap();
        assert!(!report.has_errors(), "{:?}", report.findings);
        assert!(
            report
                .warnings()
                .any(|w| w.message.contains("missing_parent_tex"))
        );
    }

    #[test]
    fn compound_ingredient_reads_ingredients_only_when_children_absent() {
        let dir = tempfile::tempdir().unwrap();
        let mut files = complete_mod_files();
        for (p, body) in &mut files {
            if *p == "data/glow/recipe/glow_stone.json" {
                *body = br#"{
                    "type": "minecraft:crafting_shapeless",
                    "ingredients": [{
                        "neoforge:ingredient_type": "neoforge:compound",
                        "children": ["glow:glow_shard"],
                        "ingredients": ["glow:ignored_when_children_present"]
                    }],
                    "result": {"id": "glow:glow_stone"}
                }"#;
            }
        }
        let (manifest, content) = write_mod(dir.path(), BASE_MANIFEST, &files);
        let report = check(&content, &manifest).unwrap();
        assert!(!report.has_errors(), "{:?}", report.findings);

        // Control: when `children` is absent, `ingredients` IS checked.
        let dir2 = tempfile::tempdir().unwrap();
        for (p, body) in &mut files {
            if *p == "data/glow/recipe/glow_stone.json" {
                *body = br#"{
                    "type": "minecraft:crafting_shapeless",
                    "ingredients": [{
                        "neoforge:ingredient_type": "neoforge:compound",
                        "ingredients": ["glow:missing_item"]
                    }],
                    "result": {"id": "glow:glow_stone"}
                }"#;
            }
        }
        let (manifest2, content2) = write_mod(dir2.path(), BASE_MANIFEST, &files);
        let report2 = check(&content2, &manifest2).unwrap();
        assert!(
            report2
                .errors()
                .any(|e| e.message.contains("glow:missing_item"))
        );
    }

    #[test]
    fn recipe_filter_downgrades_missing_recipe_ids_to_warning() {
        let dir = tempfile::tempdir().unwrap();
        let mut files = complete_mod_files();
        files.push(("data/glow/recipe_filter/swap.json", br#"{"filters": []}"#));
        for (p, body) in &mut files {
            if *p == "data/glow/recipe/glow_stone.json" {
                *body = br#"{"type": "minecraft:crafting_shapeless", "ingredients": ["glow:filtered_out"], "result": {"id": "glow:glow_stone"}}"#;
            }
        }
        let (manifest, content) = write_mod(dir.path(), BASE_MANIFEST, &files);
        let report = check(&content, &manifest).unwrap();
        assert!(!report.has_errors(), "{:?}", report.findings);
        assert!(
            report
                .warnings()
                .any(|w| w.message.contains("glow:filtered_out"))
        );
    }

    #[test]
    fn model_decoder_accepts_trailing_content_like_game_loader() {
        let dir = tempfile::tempdir().unwrap();
        let mut files = complete_mod_files();
        for (p, body) in &mut files {
            if *p == "assets/glow/models/block/glow_stone.json" {
                *body = br#"{"parent": "minecraft:block/cube_all", "textures": {"all": "glow:block/glow_stone"}} {"trailing": true}"#;
            }
        }
        let (manifest, content) = write_mod(dir.path(), BASE_MANIFEST, &files);
        let report = check(&content, &manifest).unwrap();
        assert!(!report.has_errors(), "{:?}", report.findings);
    }
}
