//! `/tellraw` (TellRawCommand) and `/title` (TitleCommand).
use super::{Arg, Context, Game, R, Target, err};
use horizon_client::{hud_overlays::Titles, lan::data::component_nbt, text::Text};
use horizon_protocol::packets::play::{self, Clientbound as C};

/// Which contents `ComponentSerialization` decodes of a component object, as
/// far as resolving them differs: a `type` pins it to the typed codec alone,
/// otherwise the fuzzy codecs win in bootstrap order.
fn contents_kind(o: &serde_json::Map<String, serde_json::Value>) -> &'static str {
    match o.get("type").and_then(serde_json::Value::as_str) {
        Some("score") => "score",
        Some("selector") => "selector",
        Some("nbt") => "nbt",
        Some("translatable") => "translatable",
        Some(_) => "other",
        None => {
            let string_field = |k: &str| o.get(k).is_some_and(serde_json::Value::is_string);
            if string_field("text") || string_field("keybind") {
                "other"
            } else if string_field("translate") {
                "translatable"
            } else if o.contains_key("score") {
                "score"
            } else if o.contains_key("selector") {
                "selector"
            } else if o.contains_key("nbt") {
                "nbt"
            } else {
                "other"
            }
        }
    }
}

/// `EntitySelector.COMPILABLE_CODEC` (`CompilableString.CommandParserHelper.apply`):
/// the `selector` of a selector component and the `entity` of an nbt
/// component are parsed when the component is decoded, and text left after
/// the selector is `command.trailing_data`. Either failure makes the whole
/// component invalid, with vanilla's message. (A score `name` is an `Either`
/// that falls back to a plain name, so it never fails.) A field the contents
/// do not have is never decoded, so nothing in it fails.
fn invalid_selector(
    v: &serde_json::Value,
    reg: &horizon_client::command::Registries,
) -> Option<String> {
    match v {
        serde_json::Value::Array(a) => a.iter().find_map(|x| invalid_selector(x, reg)),
        serde_json::Value::Object(o) => {
            let kind = contents_kind(o);
            let source = match kind {
                "selector" => o.get("selector"),
                "nbt" => o.get("entity"),
                _ => None,
            };
            if let Some(source) = source.and_then(serde_json::Value::as_str)
                && let Some(why) = compile_selector(source, reg)
            {
                return Some(format!("Invalid selector component: {source}: {why}"));
            }
            // Only descend into component-valued fields of the selected codecs.
            o.iter().find_map(|(field, value)| {
                let child = match field.as_str() {
                    "extra" => value,
                    "separator" if matches!(kind, "selector" | "nbt") => value,
                    "with" if kind == "translatable" => value,
                    "hover_event" => match value.get("action")?.as_str()? {
                        "show_text" => value.get("value").or_else(|| value.get("contents"))?,
                        "show_entity" => value.get("name")?,
                        _ => return None,
                    },
                    _ => return None,
                };
                invalid_selector(child, reg)
            })
        }
        _ => None,
    }
}

/// `EntitySelectorParser.parse` on all of `source`; the error's
/// `getMessage` on failure.
fn compile_selector(source: &str, reg: &horizon_client::command::Registries) -> Option<String> {
    let mut reader = horizon_client::command::Reader::new(source);
    match horizon_client::command::selector::parse(&mut reader, reg, true) {
        Err(e) => Some(match e.context() {
            Some(context) => format!(
                "{} at position {}: {context}",
                e.message.plain(),
                e.java_cursor()
            ),
            None => e.message.plain(),
        }),
        Ok(_) if reader.can_read() => {
            let parsed = &source[..reader.cursor];
            let leftovers = &source[reader.cursor..];
            Some(
                horizon_client::text::Text::tr(
                    "command.trailing_data",
                    &[&format!("{parsed}[{leftovers}]")],
                )
                .plain(),
            )
        }
        Ok(_) => None,
    }
}

/// `ComponentUtils.formatList(values, separator, formatter)`: the values
/// joined by `separator`, empty when there are none.
fn format_list(values: Vec<Text>, separator: &Text) -> Text {
    let mut out = Text::empty();
    for (i, value) in values.into_iter().enumerate() {
        if i > 0 {
            out.push(separator.clone());
        }
        out.push(value);
    }
    out
}

/// `ComponentUtils.DEFAULT_SEPARATOR`: ", " in gray.
fn default_separator() -> Text {
    Text::literal(", ").with_color(horizon_client::text::GRAY)
}

/// The style fields of a component object, as `Style`'s codec writes them.
const STYLE_KEYS: &[&str] = &[
    "color",
    "shadow_color",
    "bold",
    "italic",
    "underlined",
    "strikethrough",
    "obfuscated",
    "click_event",
    "hover_event",
    "insertion",
    "font",
];

/// A resolved contents result as one component object: an array is an empty
/// root over its elements, a string a plain literal.
fn wrap_component(v: serde_json::Value) -> serde_json::Value {
    use serde_json::Value;
    match v {
        Value::Object(_) => v,
        Value::Array(items) => serde_json::json!({ "text": "", "extra": items }),
        Value::String(s) => serde_json::json!({ "text": s }),
        _ => serde_json::json!({ "text": "" }),
    }
}

/// Whether a JSON value decodes as a component at all (`ComponentSerialization`):
/// a string, an object, or an array of components. An interpreted NBT element
/// that does not (`NbtContents.resolve` drops a failed parse element) is
/// dropped instead of becoming an empty piece.
fn decodes_as_component(v: &serde_json::Value) -> bool {
    use serde_json::Value;
    match v {
        Value::String(_) | Value::Object(_) => true,
        Value::Array(items) => items.iter().all(decodes_as_component),
        _ => false,
    }
}

/// `MutableComponent.append`: one more sibling under the root contents.
fn append_sibling(root: &mut serde_json::Value, sibling: serde_json::Value) {
    if let serde_json::Value::Object(fields) = root {
        if let Some(serde_json::Value::Array(extra)) = fields.get_mut("extra") {
            extra.push(sibling);
        } else {
            fields.insert("extra".into(), serde_json::Value::Array(vec![sibling]));
        }
    }
}

impl Game<'_> {
    /// `ComponentArgument.getResolvedComponent` for the source
    /// (`ResolutionContext.create(source)`), selectors joined by
    /// ComponentUtils.DEFAULT_SEPARATOR.
    pub(in crate::game) fn component_arg(&mut self, ctx: &Context, name: &str) -> R<Text> {
        self.component_arg_for(ctx, name, None)
    }
    /// `component_arg` with `ResolutionContext.withEntityOverride`: `*` in a
    /// `score` is `target` (TitleCommand.showTitle resolves for each player).
    fn component_arg_for(&mut self, ctx: &Context, name: &str, target: Option<Target>) -> R<Text> {
        let Some(Arg::Str(json)) = ctx.get(name) else {
            return Ok(Text::empty());
        };
        let value: serde_json::Value =
            serde_json::from_str(json).map_err(|e| err("argument.component.invalid", &[&e]))?;
        if let Some(message) = invalid_selector(&value, &self.ui.registries) {
            return Err(err("argument.component.invalid", &[&message]));
        }
        // Keyed by component-object identity, so two equal objects at
        // different places (each its own occurrence, as in vanilla) do not
        // share the first one's resolution.
        let mut resolved: Vec<(*const serde_json::Map<String, serde_json::Value>, Text)> =
            Vec::new();
        self.resolve_component_contents(&value, target, &mut resolved)?;
        let mut resolve = |raw: &str| format_list(self.selector_names(raw), &default_separator());
        Ok(horizon_client::component::to_text_with(
            &value,
            &mut resolve,
            &mut |o| {
                resolved
                    .iter()
                    .find(|(k, _)| std::ptr::eq(*k, o))
                    .map(|(_, t)| t.clone())
            },
        ))
    }
    /// `ComponentArgument.getResolvedComponent` as the component tree a boss
    /// bar, objective, score or team stores.
    pub(in crate::game) fn resolve_stored_component(
        &mut self,
        value: serde_json::Value,
    ) -> R<serde_json::Value> {
        if let Some(message) = invalid_selector(&value, &self.ui.registries) {
            return Err(err("argument.component.invalid", &[&message]));
        }
        Ok(self.resolve_display_json(value, None, 0)?.0)
    }
    /// NbtContents.resolve (the path's values in the entity, block or storage
    /// data, rich-styled or plain or interpreted), ScoreContents.resolve (the
    /// holder's score in the objective) and SelectorContents.resolve, for every
    /// component object. Children come first, so the components inside a
    /// `separator` are resolved before the selector that joins with it.
    fn resolve_component_contents(
        &mut self,
        v: &serde_json::Value,
        target: Option<Target>,
        out: &mut Vec<(*const serde_json::Map<String, serde_json::Value>, Text)>,
    ) -> R<()> {
        match v {
            serde_json::Value::Object(o) => {
                for (_, x) in o {
                    self.resolve_component_contents(x, target, out)?;
                }
                // ComponentSerialization.StrictEither: with a `type` field
                // only the typed codec decodes, so only that contents
                // resolves. Without one, the FuzzyCodec tries the contents
                // codecs in bootstrap order (text, translatable, keybind,
                // score, selector, nbt, object), so a `text`, `translate` or
                // `keybind` beside a `score`, `selector` or `nbt` is the
                // component's contents and the rest are ignored.
                let typed = o.get("type").and_then(serde_json::Value::as_str);
                if typed.is_none()
                    && ["text", "translate", "keybind"]
                        .iter()
                        .any(|k| o.get(*k).is_some_and(serde_json::Value::is_string))
                {
                    return Ok(());
                }
                let text = if (typed == Some("score") || typed.is_none()) && o.contains_key("score")
                {
                    self.resolve_score_component(o, target)?
                } else if (typed == Some("selector") || typed.is_none())
                    && o.contains_key("selector")
                {
                    let mut lookup = |m: &serde_json::Map<String, serde_json::Value>| {
                        out.iter()
                            .find(|(k, _)| std::ptr::eq(*k, m))
                            .map(|(_, t)| t.clone())
                    };
                    self.resolve_selector_component(o, &mut lookup)
                } else if (typed == Some("nbt") || typed.is_none()) && o.contains_key("nbt") {
                    let mut lookup = |m: &serde_json::Map<String, serde_json::Value>| {
                        out.iter()
                            .find(|(k, _)| std::ptr::eq(*k, m))
                            .map(|(_, t)| t.clone())
                    };
                    self.resolve_nbt_component(o, target, 0, &mut lookup)
                } else {
                    return Ok(());
                };
                out.push((o as *const _, text));
            }
            serde_json::Value::Array(a) => {
                for x in a {
                    self.resolve_component_contents(x, target, out)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
    /// SelectorContents.resolve: the matched entities' display names joined by
    /// the object's own `separator` (ComponentUtils.formatList), else
    /// ComponentUtils.DEFAULT_SEPARATOR.
    fn resolve_selector_component(
        &mut self,
        o: &serde_json::Map<String, serde_json::Value>,
        contents: &mut dyn FnMut(&serde_json::Map<String, serde_json::Value>) -> Option<Text>,
    ) -> Text {
        let Some(raw) = o.get("selector").and_then(|v| v.as_str()) else {
            return Text::empty();
        };
        let names = self.selector_names(raw);
        let separator = match o.get("separator") {
            Some(sep) => horizon_client::component::to_text_with(
                sep,
                &mut |s| format_list(self.selector_names(s), &default_separator()),
                contents,
            ),
            None => default_separator(),
        };
        format_list(names, &separator)
    }
    /// `EntitySelector.findEntities` then `Entity.getDisplayName` for each.
    fn selector_names(&mut self, raw: &str) -> Vec<Text> {
        let mut reader = horizon_client::command::Reader::new(raw);
        let entities = horizon_client::command::args::ArgType::Entity {
            single: false,
            players: false,
        };
        let Ok(Arg::Entity(sel)) = entities.parse(&mut reader, &self.ui.registries) else {
            return vec![Text::literal(raw)];
        };
        self.select(&sel)
            .into_iter()
            .map(|t| self.target_name(t))
            .collect()
    }
    /// The text of a `score` component (ScoreContents.resolve): the named
    /// holder's score, `*` being `target` (the source's entity when none).
    fn resolve_score_component(
        &mut self,
        o: &serde_json::Map<String, serde_json::Value>,
        target: Option<Target>,
    ) -> R<Text> {
        let score = o.get("score");
        let field = |k: &str| score.and_then(|s| s.get(k)).and_then(|v| v.as_str());
        let (name, objective) = (
            field("name").unwrap_or(""),
            field("objective").unwrap_or(""),
        );
        // findTargetName: a selector that matches one entity is that entity,
        // one that matches none is just the name.
        let mut reader = horizon_client::command::Reader::new(name);
        let ty = horizon_client::command::args::ArgType::Entity {
            single: false,
            players: false,
        };
        let mut holder = name.to_owned();
        if let Ok(Arg::Entity(sel)) = ty.parse(&mut reader, &self.ui.registries)
            && !reader.can_read()
        {
            let found = self.select(&sel);
            if found.len() > 1 {
                return Err(err("argument.entity.toomany", &[]));
            }
            if let Some(t) = found.first().and_then(|t| self.holder_name(*t)) {
                holder = t;
            }
        }
        // ScoreContents.resolve: `defaultScoreboardEntity` replaces `*`. It is
        // the source's entity (`ResolutionContext.Builder.withSource`) unless
        // `target` overrides it; the console has none, so `*` stays a name.
        if holder == "*"
            && let Some(name) = target
                .or_else(|| self.source_entity())
                .and_then(|t| self.holder_name(t))
        {
            holder = name;
        }
        let board = &self.score.board;
        let (Some(objective), Some(score)) =
            (board.objective(objective), board.score(&holder, objective))
        else {
            return Ok(Text::empty());
        };
        // numberFormatOrDefault(StyledFormat.NO_STYLE).
        let format = (score.number_format.clone())
            .or_else(|| objective.number_format.clone())
            .unwrap_or(horizon_client::scoreboard::NumberFormat::Styled(
                serde_json::json!({}),
            ));
        Ok(format.format(score.value))
    }
    /// The text of an `nbt` component (`NbtContents.resolve`): the path's
    /// values joined by the object's own `separator`, else the no-style
    /// `", "` default; an interpreted value is itself resolved against
    /// `target` first, as vanilla resolves the parsed component.
    fn resolve_nbt_component(
        &mut self,
        o: &serde_json::Map<String, serde_json::Value>,
        target: Option<Target>,
        depth: usize,
        contents: &mut dyn FnMut(&serde_json::Map<String, serde_json::Value>) -> Option<Text>,
    ) -> Text {
        let plain = o.get("plain").and_then(|v| v.as_bool()) == Some(true);
        let interpret = o.get("interpret").and_then(|v| v.as_bool()) == Some(true);
        let separator = match o.get("separator") {
            Some(sep) => horizon_client::component::to_text_with(
                sep,
                &mut |s| format_list(self.selector_names(s), &default_separator()),
                contents,
            ),
            None => Text::literal(", "),
        };
        let mut out = Text::empty();
        let mut first = true;
        for tag in self.nbt_tag_values(o) {
            let piece = if interpret {
                let json = horizon_client::scoreboard::tag_to_json(&tag);
                // An element that does not decode as a component fails its
                // parse and is dropped, like a failed resolution below.
                if !decodes_as_component(&json) {
                    continue;
                }
                match self.resolve_display_json(json, target, depth + 1) {
                    // `NbtContents.resolve` catches a failed element's
                    // resolution and drops just that element.
                    Err(_) => continue,
                    Ok((json, _)) => horizon_client::scoreboard::comp_text(&json),
                }
            } else if plain {
                Text::literal(horizon_client::snbt::pretty(&tag).plain())
            } else {
                horizon_client::snbt::pretty(&tag)
            };
            if !first {
                out.push(separator.clone());
            }
            first = false;
            out.push(piece);
        }
        out
    }
    /// The values an `nbt` object's path matches, in source and path order
    /// (the stream `NbtContents.resolve` formats).
    fn nbt_tag_values(
        &mut self,
        o: &serde_json::Map<String, serde_json::Value>,
    ) -> Vec<horizon_core::nbt::Tag> {
        use horizon_core::nbt::Tag;
        let path = o.get("nbt").and_then(|v| v.as_str()).unwrap_or("");
        let mut sources: Vec<Tag> = Vec::new();
        if let Some(sel) = o.get("entity").and_then(|v| v.as_str()) {
            let mut reader = horizon_client::command::Reader::new(sel);
            let ty = horizon_client::command::args::ArgType::Entity {
                single: false,
                players: false,
            };
            if let Ok(Arg::Entity(s)) = ty.parse(&mut reader, &self.ui.registries) {
                for t in self.select(&s) {
                    if let Ok(tag) = self.data_of(&super::data::DataRef::Entity(t)) {
                        sources.push(tag);
                    }
                }
            }
        } else if let Some(id) = o.get("storage").and_then(|v| v.as_str()) {
            let id = if id.contains(':') {
                id.to_owned()
            } else {
                format!("minecraft:{id}")
            };
            sources.push(self.score.storage.get(&id));
        } else if let Some(pos) = o.get("block").and_then(|v| v.as_str()) {
            // `BlockDataSource.getData`: `Coordinates.getBlockPos` of the source.
            let mut reader = horizon_client::command::Reader::new(pos);
            let ty = horizon_client::command::args::ArgType::BlockPos;
            if let Ok(Arg::Coords(at)) = ty.parse(&mut reader, &self.ui.registries)
                && !reader.can_read()
            {
                let at = self.resolve_coords(&at).map(|v| v.floor() as i32);
                if let Ok(tag) = self.data_of(&super::data::DataRef::Block(at)) {
                    sources.push(tag);
                }
            }
        }
        let Ok(compiled) = horizon_client::nbt_path::NbtPath::parse(path) else {
            return Vec::new();
        };
        sources
            .iter()
            .flat_map(|data| compiled.get(data).unwrap_or_default())
            .collect()
    }
    /// `SelectorContents.resolve` as a component tree: one match is its
    /// display-name component itself, several are joined by the resolved
    /// `separator` (else `ComponentUtils.DEFAULT_SEPARATOR`) under an empty
    /// root, as `ComponentUtils.formatList` builds it.
    fn resolve_selector_json(
        &mut self,
        raw: &str,
        separator: Option<serde_json::Value>,
        target: Option<Target>,
        depth: usize,
    ) -> R<serde_json::Value> {
        use serde_json::Value;
        let names: Vec<Value> = self
            .selector_names(raw)
            .iter()
            .map(Text::component)
            .collect();
        // `SelectorContents.resolve` finds the entities, then resolves the
        // separator, so a separator selector draws after the contents'.
        let separator = match separator {
            Some(separator) => self.resolve_display_json(separator, target, depth + 1)?.0,
            None => default_separator().component(),
        };
        Ok(match names.len() {
            0 => serde_json::json!({ "text": "" }),
            1 => names.into_iter().next().expect("one name"),
            _ => {
                let mut extra = Vec::new();
                for (index, name) in names.into_iter().enumerate() {
                    if index > 0 {
                        extra.push(separator.clone());
                    }
                    extra.push(name);
                }
                serde_json::json!({ "text": "", "extra": extra })
            }
        })
    }
    /// `NbtContents.resolve` as a component tree: the pieces are reduced as
    /// vanilla reduces them (`acc.append(separator).append(piece)`), each
    /// rich or plain piece an empty root over its styled (or plain) spans,
    /// an interpreted piece the parsed component resolved against `target`.
    fn resolve_nbt_json(
        &mut self,
        o: &serde_json::Map<String, serde_json::Value>,
        target: Option<Target>,
        depth: usize,
    ) -> R<serde_json::Value> {
        use serde_json::Value;
        let plain = o.get("plain").and_then(|v| v.as_bool()) == Some(true);
        let interpret = o.get("interpret").and_then(|v| v.as_bool()) == Some(true);
        // `DEFAULT_NO_STYLE_SEPARATOR`: ", " with no style. The separator is
        // part of the contents, resolved here as `NbtContents.resolve` does.
        let separator = match o.get("separator").cloned() {
            Some(separator) => self.resolve_display_json(separator, target, depth + 1)?.0,
            None => serde_json::json!({ "text": ", " }),
        };
        let mut result: Option<Value> = None;
        for tag in self.nbt_tag_values(o) {
            let piece = if interpret {
                let json = horizon_client::scoreboard::tag_to_json(&tag);
                // An element that does not decode as a component fails its
                // parse and is dropped, like a failed resolution below.
                if !decodes_as_component(&json) {
                    continue;
                }
                match self.resolve_display_json(json, target, depth + 1) {
                    // `NbtContents.resolve` catches a failed element's
                    // resolution and drops just that element.
                    Err(_) => continue,
                    Ok((json, _)) => wrap_component(json),
                }
            } else if plain {
                let pretty = horizon_client::snbt::pretty(&tag);
                Value::Object(
                    [
                        ("text".into(), Value::String(String::new())),
                        (
                            "extra".into(),
                            Value::Array(
                                pretty
                                    .spans
                                    .iter()
                                    .map(|s| Value::String(s.text.clone()))
                                    .collect(),
                            ),
                        ),
                    ]
                    .into_iter()
                    .collect(),
                )
            } else {
                // `TextComponentTagVisitor` appends its styled spans to an
                // empty root, so even a one-span piece keeps that wrapper.
                let component = horizon_client::snbt::pretty(&tag).component();
                match component {
                    Value::Object(fields)
                        if !fields.contains_key("extra") && !fields.is_empty() =>
                    {
                        let mut wrapper = serde_json::Map::new();
                        wrapper.insert("text".into(), Value::String(String::new()));
                        wrapper.insert("extra".into(), Value::Array(vec![Value::Object(fields)]));
                        Value::Object(wrapper)
                    }
                    other => other,
                }
            };
            match &mut result {
                None => result = Some(piece),
                Some(acc) => {
                    append_sibling(acc, separator.clone());
                    append_sibling(acc, piece);
                }
            }
        }
        Ok(result.unwrap_or_else(|| serde_json::json!({ "text": "" })))
    }
    /// `TextDisplay.readAdditionalSaveData` on a server level: the saved text
    /// resolves once, here at load, against the display itself as the
    /// command source (`createCommandSourceStackForNameResolution`), and the
    /// resolved component is what is kept and sent from then on.
    pub(in crate::game) fn resolve_loaded_text_display(&mut self, id: u32, kind: &str) {
        use horizon_core::nbt::Tag;
        if kind != "minecraft:text_display" {
            return;
        }
        let Some(raw) = self.persist.raw.get(&id).cloned() else {
            return;
        };
        let Some(text_tag) = raw.get("text").cloned() else {
            return;
        };
        // A plain string is a literal (`ComponentSerialization`'s string branch), even one
        // that holds JSON: nothing in it resolves.
        if !matches!(text_tag, Tag::Compound(_) | Tag::List(_)) {
            return;
        }
        let value = horizon_client::scoreboard::tag_to_json(&text_tag);
        let position = horizon_client::entity_nbt::position(&raw).unwrap_or_default();
        let source = super::execute::Source {
            entity: Some(Target::Other(id)),
            pos: [position.x, position.y, position.z],
            rot: horizon_client::entity_nbt::rotation(&raw),
            ..self.server_source()
        };
        let target = Some(Target::Other(id));
        let resolved = self.with_source(source, move |g| g.resolve_display_json(value, target, 0));
        // `TextDisplay.readAdditionalSaveData` catches a failed resolution
        // (a score name matching several entities) and leaves the text
        // unset: the display's default empty component, not the raw tree.
        let (resolved, changed) = match resolved {
            Err(_) => (serde_json::json!({ "text": "" }), true),
            Ok(pair) => pair,
        };
        if !changed {
            return;
        }
        if let Some(Tag::Compound(fields)) = self.persist.raw.get_mut(&id) {
            fields.insert(
                "text".into(),
                horizon_client::scoreboard::component_tag(&resolved),
            );
        }
    }
    /// `SignBlockEntity.loadAdditional` on a server level: the lines of a sign
    /// with `allow_op_features` resolve as it loads (`resolveLines`), with the
    /// sign as the command source (`createCommandSourceStack`: the block's
    /// centre, no entity). A line that fails to resolve stays as it was saved.
    /// Signs read with their chunk have no level yet and don't come here.
    pub(in crate::game) fn resolve_loaded_sign(
        &mut self,
        pos: [i32; 3],
        entity: &mut horizon_client::chunk::block_entity::BlockEntity,
    ) {
        use horizon_core::nbt::Tag;
        let horizon_client::chunk::block_entity::BlockEntity::Sign(sign) = entity else {
            return;
        };
        if !sign.allow_op_features {
            return;
        }
        let source = super::execute::Source {
            entity: None,
            pos: pos.map(|axis| f64::from(axis) + 0.5),
            rot: [0.0, 0.0],
            ..self.server_source()
        };
        self.with_source(source, |game| {
            for side in [&mut sign.front, &mut sign.back] {
                side.modify_lines(|line| {
                    // A plain string is a literal: nothing in it resolves.
                    if !matches!(line, Tag::Compound(_) | Tag::List(_)) {
                        return None;
                    }
                    let value = horizon_client::scoreboard::tag_to_json(line);
                    // A selector that doesn't parse has nothing to resolve to.
                    if invalid_selector(&value, &game.ui.registries).is_some() {
                        return None;
                    }
                    match game.resolve_display_json(value, None, 0) {
                        Ok((resolved, true)) => {
                            Some(horizon_client::scoreboard::component_tag(&resolved))
                        }
                        _ => None,
                    }
                });
            }
        });
    }
    /// `ComponentUtils.resolve` for one saved component tree, contents
    /// first, then siblings, then the style's hover: a `score`, `selector`
    /// or `nbt` object's contents become the
    /// resolved text under the object's own style, as vanilla builds the
    /// replacement component. Returns the rewritten tree and whether
    /// anything in it resolved, or the error a contents resolution throws
    /// (a score name matching several entities): a command fails with it,
    /// `TextDisplay.readAdditionalSaveData` leaves the text unset, and an
    /// interpreted NBT element is dropped.
    fn resolve_display_json(
        &mut self,
        v: serde_json::Value,
        target: Option<Target>,
        depth: usize,
    ) -> R<(serde_json::Value, bool)> {
        use serde_json::Value;
        // `ResolutionContext`'s depth limit (100 by default): past it the
        // rest is copied untouched. Interpreted NBT re-enters here, so a
        // storage value that interprets itself stops instead of recursing.
        if depth > 100 {
            return Ok((v, false));
        }
        match v {
            Value::Array(list) => {
                let mut changed = false;
                let mut out = Vec::with_capacity(list.len());
                for x in list {
                    let (x, c) = self.resolve_display_json(x, target, depth + 1)?;
                    changed |= c;
                    out.push(x);
                }
                Ok((Value::Array(out), changed))
            }
            Value::Object(mut o) => {
                // `ComponentUtils.resolve` resolves the contents first, then
                // the siblings, then the style's hover. Which contents the
                // codec picks comes first of all (the same order as
                // `resolve_component_contents`): a `type` pins it to the typed
                // codec alone, otherwise the fuzzy codecs win in bootstrap
                // order, so a stray `separator` or `with` beside contents
                // that has no such field is ignored, never resolved.
                let kind = contents_kind(&o);
                let mut changed = false;
                // The contents: a dynamic part replaces the contents, a
                // translatable's `with` (its only field a component can nest
                // in) resolves in place, and a selector's or nbt's
                // `separator` resolves inside its own contents resolution.
                let (resolved, drop): (Option<Value>, &[&str]) = match kind {
                    "score" => {
                        // `ScoreContents.resolve` throws when the name
                        // selector matches several entities; vanilla has no
                        // catch inside `ComponentUtils.resolve`, so the
                        // failure unwinds to the caller.
                        let text = self.resolve_score_component(&o, target)?;
                        (Some(text.component()), &["score"])
                    }
                    "selector" => {
                        let raw = o
                            .get("selector")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        (
                            Some(self.resolve_selector_json(
                                &raw,
                                o.get("separator").cloned(),
                                target,
                                depth,
                            )?),
                            &["selector", "separator"],
                        )
                    }
                    "nbt" => (
                        Some(self.resolve_nbt_json(&o, target, depth)?),
                        &[
                            "nbt",
                            "entity",
                            "block",
                            "storage",
                            "interpret",
                            "plain",
                            "separator",
                        ],
                    ),
                    "translatable" => {
                        if let Some(Value::Array(list)) = o.remove("with") {
                            let mut out = Vec::with_capacity(list.len());
                            for x in list {
                                let (x, c) = self.resolve_display_json(x, target, depth + 1)?;
                                changed |= c;
                                out.push(x);
                            }
                            o.insert("with".into(), Value::Array(out));
                        }
                        (None, &[])
                    }
                    _ => (None, &[]),
                };
                // The siblings next.
                if let Some(Value::Array(list)) = o.remove("extra") {
                    let mut out = Vec::with_capacity(list.len());
                    for x in list {
                        let (x, c) = self.resolve_display_json(x, target, depth + 1)?;
                        changed |= c;
                        out.push(x);
                    }
                    o.insert("extra".into(), Value::Array(out));
                }
                // Then the style's hover text.
                if let Some(Value::Object(hover)) = o.get_mut("hover_event")
                    && hover.get("action").and_then(Value::as_str) == Some("show_text")
                {
                    for key in ["value", "contents"] {
                        if let Some(x) = hover.remove(key) {
                            let (x, c) = self.resolve_display_json(x, target, depth + 1)?;
                            changed |= c;
                            hover.insert(key.into(), x);
                        }
                    }
                }
                match resolved {
                    None => Ok((Value::Object(o), changed)),
                    Some(mut base) => {
                        base = wrap_component(base);
                        if let Value::Object(fields) = &mut base {
                            for (key, value) in o {
                                if key == "type" || drop.contains(&key.as_str()) {
                                    continue;
                                }
                                // `ComponentUtils.resolve` appends the
                                // original siblings after the resolved
                                // contents, so an `extra` the resolved text
                                // already built keeps the original suffix
                                // behind it instead of replacing it.
                                if key == "extra"
                                    && let Value::Array(ref original) = value
                                    && let Some(Value::Array(existing)) = fields.get_mut("extra")
                                {
                                    existing.extend(original.iter().cloned());
                                    continue;
                                }
                                // `MutableComponent.withStyle(original)` is
                                // `original.applyTo(resolved)`: the original
                                // object's style fields win over the resolved
                                // contents' own, field by field (a name's red
                                // behind a blue selector goes blue). Other
                                // keys a typed object ignored on decode (a
                                // stray `text` beside a typed score) stay the
                                // resolved contents' instead.
                                if STYLE_KEYS.contains(&key.as_str()) {
                                    fields.insert(key, value);
                                } else {
                                    fields.entry(key).or_insert(value);
                                }
                            }
                        }
                        Ok((base, true))
                    }
                }
            }
            other => Ok((other, false)),
        }
    }
    /// The players the command reaches: the window's own and the LAN guests.
    fn player_targets(&mut self, ctx: &Context) -> R<Vec<Target>> {
        let targets = self.entities(ctx, "targets", true)?;
        Ok(targets
            .into_iter()
            .filter(|t| matches!(t, Target::Player | Target::Guest(_)))
            .collect())
    }
    pub(super) fn cmd_tellraw(&mut self, ctx: &Context) -> R<i32> {
        let players = self.player_targets(ctx)?;
        // Each player's chat (a guest's through the connection), the message
        // resolved for that player (TellRawCommand).
        for &t in &players {
            let message = self.component_arg_for(ctx, "message", Some(t))?;
            self.for_player(t, |g| g.system_message(message.clone()));
        }
        Ok(players.len() as i32)
    }
    pub(super) fn cmd_title(&mut self, ctx: &Context) -> R<i32> {
        let players = self.player_targets(ctx)?;
        let n = players.len();
        let name = players
            .first()
            .map_or_else(Text::empty, |t| self.target_name(*t));
        let single = n == 1;
        let key = if ctx.has("clear") {
            self.titles_or_packet(
                &players,
                Titles::clear,
                C::ClearTitles(play::Bool1 { value: false }),
            );
            "cleared"
        } else if ctx.has("reset") {
            self.titles_or_packet(
                &players,
                |t| {
                    t.clear();
                    t.reset_times();
                },
                C::ClearTitles(play::Bool1 { value: true }),
            );
            "reset"
        } else if ctx.has("times") {
            let get = |k: &str| match ctx.get(k) {
                Some(Arg::Int(v)) => *v,
                _ => -1,
            };
            let (fade_in, stay, fade_out) = (get("fadeIn"), get("stay"), get("fadeOut"));
            self.titles_or_packet(
                &players,
                |t| t.set_times(fade_in, stay, fade_out),
                C::SetTitlesAnimation(play::TitlesAnimation {
                    fade_in,
                    stay,
                    fade_out,
                }),
            );
            "times"
        } else {
            let (kind, key) = if ctx.has("subtitle") {
                ("subtitle", "show.subtitle")
            } else if ctx.has("actionbar") {
                ("actionbar", "show.actionbar")
            } else {
                ("title", "show.title")
            };
            self.send_resolved_title(ctx, &players, kind)?;
            key
        };
        let message = if single {
            Text::translate(&format!("commands.title.{key}.single"), &[name])
        } else {
            Text::translate(
                &format!("commands.title.{key}.multiple"),
                &[Text::literal(n.to_string())],
            )
        };
        self.feedback(message);
        Ok(n as i32)
    }
    /// TitleCommand.showTitle: the component is resolved for each target
    /// (`ResolutionContext.withEntityOverride`) and sent to that target.
    fn send_resolved_title(&mut self, ctx: &Context, players: &[Target], kind: &str) -> R<()> {
        for &t in players {
            let text = self.component_arg_for(ctx, "title", Some(t))?;
            let sent = play::Text {
                text: component_nbt(&text.component()),
            };
            let packet = match kind {
                "subtitle" => C::SetSubtitleText(sent),
                "actionbar" => C::SetActionBarText(sent),
                _ => C::SetTitleText(sent),
            };
            self.titles_or_packet(
                &[t],
                |titles| match kind {
                    "subtitle" => titles.set_subtitle(text),
                    "actionbar" => titles.set_overlay(text, false),
                    _ => titles.set_title(text),
                },
                packet,
            );
        }
        Ok(())
    }
    /// TitleCommand's `connection.send` for each player: a guest is sent the
    /// packet, the window's own player shows it.
    fn titles_or_packet(&mut self, players: &[Target], local: impl FnOnce(&mut Titles), packet: C) {
        let mut local = Some(local);
        for &t in players {
            match t {
                Target::Player if self.lan_acting.is_some() => {
                    self.guest_packets.push(packet.clone());
                }
                Target::Player => {
                    if let Some(local) = local.take() {
                        local(&mut self.titles);
                    }
                }
                Target::Guest(conn) => {
                    if let Some(host) = self.lan.as_ref() {
                        host.hub.send_to(conn, &packet);
                    }
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::invalid_selector;
    use horizon_client::command::Registries;

    fn check(json: &str) -> Option<String> {
        invalid_selector(&serde_json::from_str(json).unwrap(), &Registries::default())
    }

    #[test]
    fn a_selector_component_is_compiled_when_decoded() {
        assert_eq!(check(r#"{"selector":"@a"}"#), None);
        let bad = check(r#"{"selector":"@a[x"}"#).unwrap();
        assert!(
            bad.starts_with("Invalid selector component: @a[x: "),
            "{bad}"
        );
    }

    #[test]
    fn text_after_the_selector_is_trailing_data() {
        let bad = check(r#"["x",{"extra":[{"selector":"@s foo"}]}]"#).unwrap();
        assert!(
            bad.starts_with("Invalid selector component: @s foo: "),
            "{bad}"
        );
        assert!(
            bad.contains("command.trailing_data") || bad.contains("Trailing"),
            "{bad}"
        );
    }

    #[test]
    fn an_nbt_entity_is_compiled_and_a_score_name_is_not() {
        assert!(check(r#"{"nbt":"a","entity":"@e[type"}"#).is_some());
        assert_eq!(check(r#"{"nbt":"a","storage":"x:y"}"#), None);
        assert_eq!(
            check(r#"{"score":{"name":"@a foo","objective":"o"}}"#),
            None
        );
    }

    #[test]
    fn a_field_the_contents_do_not_have_is_not_compiled() {
        for unused in [
            r#"{"text":"hi","unused":{"selector":"@z"}}"#,
            r#"{"text":"hi","hover_event":{"action":"show_text","value":"ok","unused":{"selector":"@z"}}}"#,
            r#"{"text":"x","selector":"@a[x"}"#,
            r#"{"text":"x","separator":{"selector":"@a[x"}}"#,
            r#"{"text":"x","with":[{"selector":"@a[x"}]}"#,
            r#"{"type":"text","text":"x","nbt":"a","entity":"@a[x"}"#,
            r#"{"selector":"@a","nbt":"a","entity":"@a[x"}"#,
        ] {
            assert_eq!(check(unused), None, "{unused}");
        }
        for used in [
            r#"{"text":"hi","hover_event":{"action":"show_entity","name":{"selector":"@z"}}}"#,
            r#"{"text":"x","extra":[{"selector":"@a[x"}]}"#,
            r#"{"translate":"x","with":[{"selector":"@a[x"}]}"#,
            r#"{"selector":"@a","separator":{"selector":"@a[x"}}"#,
            r#"{"nbt":"a","storage":"x:y","separator":{"selector":"@a[x"}}"#,
            r#"{"text":"x","hover_event":{"action":"show_text","value":{"selector":"@a[x"}}}"#,
        ] {
            assert!(check(used).is_some(), "{used}");
        }
    }
}

#[cfg(test)]
#[path = "text_commands_tests.rs"]
mod text_commands_tests;
