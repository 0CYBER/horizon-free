//! The `attachment_changed` hook (see `hooks/mod.rs`).

pub trait Hooks {
    /// An attachment on `holder` was written or removed. Only the mod `mod_id`
    /// that owns `namespace` hears it. Match `namespace` and `name` against your
    /// attachment type and use its `get_existing` to read the new value or
    /// detect removal without inserting a default.
    ///
    /// The server reports sets, default insertions and removals at the level's
    /// next attachment flush, once per surviving holder and key. Rolled-back
    /// writes, lazy decoding and explicit resends don't count. Writes inside
    /// this hook still sync but don't trigger another server notification.
    ///
    /// The client reports each key applied by a sync message, including a key
    /// dropped by a replacement snapshot, after the whole message is visible.
    /// Local edits to the client's copy don't trigger the hook.
    #[hook(side = "both", contract = "listen", owner = "mod_id")]
    fn attachment_changed();
}
