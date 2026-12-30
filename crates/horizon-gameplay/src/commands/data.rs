//! `/data merge`, `get`, `remove` and `modify`, over one data accessor (entity, block or storage).
use super::host::{CommandHost, R};
use horizon_client::{
    command::{Arg, Context, snbt::parse_saved_fully},
    command_storage::CommandStorage,
    data_cmd::{self, Op, path_error},
    nbt_path::NbtPath,
    text::Text,
};
use horizon_core::nbt::{SavedOrder, SavedTag, Tag};

/// What `/data` needs from the game, for the accessor the command acts on (the host knows it,
/// so a `Target` never crosses this trait). Each method calls the game code it names.
pub trait DataHost: CommandHost {
    /// The actual stored compound, only for a storage accessor.
    fn storage_target(&mut self) -> Option<(&mut CommandStorage, &str)> {
        None
    }
    /// `DataAccessor.getData` of the target.
    fn data_of(&mut self) -> R<Tag>;

    fn tracks_order(&mut self) -> bool {
        self.storage_target().is_some()
    }

    fn saved_data_of(&mut self) -> R<SavedTag> {
        if let Some((storage, key)) = self.storage_target() {
            Ok(storage.get_saved(key))
        } else {
            self.data_of().map(SavedTag::from_value)
        }
    }

    fn set_saved_data_of(&mut self, value: SavedTag) -> R<()> {
        if let Some((storage, key)) = self.storage_target() {
            storage.set_saved(key, value);
            Ok(())
        } else {
            self.set_data_of(value.into_value())
        }
    }

    fn saved_source_data(&mut self, ctx: &Context) -> R<SavedTag> {
        self.source_data(ctx).map(SavedTag::from_value)
    }
    /// `DataAccessor.setData` of the target.
    fn set_data_of(&mut self, tag: Tag) -> R<()>;
    /// The "modified" message of the target.
    fn modified_text(&self) -> Text;
    /// The query value and any order that belongs to this particular read.
    fn query_data(&mut self) -> R<(Tag, Option<SavedOrder>)>;
    /// The query message of the target for `data` read at `path` (`None` for the whole data).
    fn query_text(&self, data: &Tag, path: Option<&NbtPath>, order: Option<&SavedOrder>) -> Text;
    /// The `get ... <scale>` message of the target.
    fn get_text(&self, path: &NbtPath, scale: f64, value: i32) -> Text;
    /// A path argument of the command.
    fn path_arg(&self, ctx: &Context, name: &str) -> R<NbtPath>;
    /// A message sent without the feedback gamerule check (`sendSuccess(.., false)`).
    fn system_feedback(&mut self, message: Text);
    /// The data of the command's source accessor (`modify ... from <source>`).
    fn source_data(&mut self, ctx: &Context) -> R<Tag>;
    /// `LootContextSources`' compute source: the provider's value in the command's loot
    /// context, as an int or a float tag.
    fn compute_source(&mut self, ctx: &Context, integer: bool) -> R<Tag>;
    /// `DataCommands.manipulateData` on the target (the game's own `data modify` entry).
    fn modify_data(&mut self, ctx: &Context) -> R<i32>;
    /// A storage target's data is the stored compound itself: an edit that changed it keeps
    /// even when the command then fails. Other targets' data is a copy, so nothing happens.
    fn keep_unsaved_storage(&mut self, data: Tag);
}

/// `DataCommands.mergeData`: literal values keep the modern argument
/// parser's decoded Tag contract through execution.
pub fn data_in(host: &mut dyn DataHost, id: &str, ctx: &Context) -> R<i32> {
    match id {
        "data.merge" => {
            let Some(Arg::Str(nbt)) = ctx.get("nbt") else {
                return Ok(0);
            };
            if host.tracks_order() {
                let source = parse_saved_fully(nbt)?;
                let old = host.saved_data_of()?;
                if horizon_client::nbt_path::too_deep(source.value(), 0) {
                    return Err(host.error("arguments.nbtpath.too_deep", &[]));
                }
                let mut result = old.copied();
                result.merge(&source);
                if old == result {
                    return Err(host.error("commands.data.merge.failed", &[]));
                }
                host.set_saved_data_of(result)?;
            } else {
                let nbt = horizon_client::command::snbt::parse_fully(nbt)?;
                let old = host.data_of()?;
                if horizon_client::nbt_path::too_deep(&nbt, 0) {
                    return Err(host.error("arguments.nbtpath.too_deep", &[]));
                }
                let result = data_cmd::merged(&old, &nbt);
                if old == result {
                    return Err(host.error("commands.data.merge.failed", &[]));
                }
                host.set_data_of(result)?;
            }
            let message = host.modified_text();
            host.feedback(message);
            Ok(1)
        }
        "data.get" => {
            let (data, order) = host.query_data()?;
            if ctx.get("path").is_none() {
                let message = host.query_text(&data, None, order.as_ref());
                host.system_feedback(message);
                return Ok(1);
            }
            let path = host.path_arg(ctx, "path")?;
            let tag = data_cmd::single_tag(&path, &data)?;
            if let Some(Arg::Double(scale)) = ctx.get("scale") {
                let value = data_cmd::scaled_value(&tag, &path, *scale)?;
                let message = host.get_text(&path, *scale, value);
                host.system_feedback(message);
                return Ok(value);
            }
            let value = data_cmd::get_value(&tag, &path)?;
            let selected = order.as_ref().and_then(|order| {
                let paths = path.saved_paths(&data);
                let [position] = paths.as_slice() else {
                    return None;
                };
                Some(order.at(position))
            });
            let message = host.query_text(&tag, Some(&path), selected);
            host.system_feedback(message);
            Ok(value)
        }
        "data.remove" => {
            let path = host.path_arg(ctx, "path")?;
            let before = host
                .tracks_order()
                .then(|| host.saved_data_of())
                .transpose()?;
            let mut data = match &before {
                Some(tag) => horizon_core::nbt::clone_tag(tag.value()),
                None => host.data_of()?,
            };
            let count = path.remove(&mut data);
            if count == 0 {
                return Err(host.error("commands.data.merge.failed", &[]));
            }
            if let Some(old) = before {
                let positions = path.saved_paths(old.value());
                host.set_saved_data_of(old.after_removal(data, positions))?;
            } else {
                host.set_data_of(data)?;
            }
            let message = host.modified_text();
            host.feedback(message);
            Ok(count as i32)
        }
        "data.modify" => host.modify_data(ctx),
        _ => Err(host.error("command.failed", &[])),
    }
}

/// `DataCommands.manipulateData`: literal sources use the same SNBT
/// decode contract as command admission; stored sources are unchanged.
pub fn data_modify(host: &mut dyn DataHost, ctx: &Context) -> R<i32> {
    let target_path = host.path_arg(ctx, "targetPath")?;
    let after_modify: Vec<&String> = ctx
        .literals
        .iter()
        .skip_while(|l| l.as_str() != "modify")
        .collect();
    let op = after_modify
        .iter()
        .find_map(|l| match l.as_str() {
            "prepend" => Some(Op::Prepend),
            "append" => Some(Op::Append),
            "set" => Some(Op::Set),
            "merge" => Some(Op::Merge),
            "insert" => Some(Op::Insert(match ctx.get("index") {
                Some(Arg::Int(i)) => *i,
                _ => 0,
            })),
            _ => None,
        })
        .unwrap_or(Op::Set);
    let tracked = host.tracks_order();
    let mut ordered = Vec::new();
    let sources: Vec<Tag> = if ctx.has("value") {
        let Some(Arg::Str(text)) = ctx.get("value") else {
            return Ok(0);
        };
        if tracked {
            ordered.push(parse_saved_fully(text)?);
            vec![horizon_core::nbt::clone_tag(ordered[0].value())]
        } else {
            vec![horizon_client::command::snbt::parse_fully(text)?]
        }
    } else if ctx.get("provider").is_some() {
        let integer = ctx.literals.iter().any(|l| l == "integer");
        vec![host.compute_source(ctx, integer)?]
    } else {
        let saved = (tracked && !ctx.has("string"))
            .then(|| host.saved_source_data(ctx))
            .transpose()?;
        let data = match &saved {
            Some(data) => horizon_core::nbt::clone_tag(data.value()),
            None => host.source_data(ctx)?,
        };
        let source_path = ctx
            .get("sourcePath")
            .map(|_| host.path_arg(ctx, "sourcePath"))
            .transpose()?;
        if let Some(saved) = saved {
            if let Some(path) = &source_path {
                ordered = path
                    .saved_paths(&data)
                    .iter()
                    .filter_map(|path| saved.at(path))
                    .collect();
            } else {
                ordered.push(saved);
            }
        }
        let tags = match source_path {
            Some(path) => path.get(&data).map_err(path_error)?,
            None => vec![data],
        };
        if ctx.has("string") {
            let start = match ctx.get("start") {
                Some(Arg::Int(i)) => Some(*i),
                _ => None,
            };
            let end = match ctx.get("end") {
                Some(Arg::Int(i)) => Some(*i),
                _ => None,
            };
            let mut out = Vec::new();
            for t in &tags {
                let text = data_cmd::as_text(t)?;
                let text = match start {
                    Some(s) => data_cmd::substring(&text, s, end)?,
                    None => text,
                };
                out.push(Tag::String(text.as_str().into()));
            }
            out
        } else {
            tags
        }
    };
    let changed = if tracked {
        let before = host.saved_data_of()?;
        let (changed, updated) =
            data_cmd::modify_saved(op, before, &target_path, sources, ordered)?;
        if changed == 0 {
            // Only storage edits the original. A zero-count edit may have
            // replaced an equal value or cleared an array before rejecting
            // its replacement without marking the file dirty.
            if let Some((storage, id)) = host.storage_target() {
                storage.set_unmarked(id, updated);
            }
            return Err(host.error("commands.data.merge.failed", &[]));
        }
        host.set_saved_data_of(updated)?;
        changed
    } else {
        let mut data = host.data_of()?;
        let changed = data_cmd::modify(op, &mut data, &target_path, &sources)?;
        if changed == 0 {
            host.keep_unsaved_storage(data);
            return Err(host.error("commands.data.merge.failed", &[]));
        }
        host.set_data_of(data)?;
        changed
    };
    let message = host.modified_text();
    host.feedback(message);
    Ok(changed as i32)
}
