//! Host method declarations; access defaults and game forwarders are generated.
use crate::*;
/// The methods of the `text` area on both sides, implemented by the game and reached through [`Host`].
#[horizon_mod_api_macros::host_area]
pub trait TextHost {
    /// Side: both.
    /// Reads a text component as `/tellraw` and `ComponentSerialization.CODEC` take it: one
    /// JSON or SNBT value (`"plain"`, `{"text":"Hi","color":"gold"}`, `["a",{"text":"b"}]`,
    /// `translate`, `extra`, click and hover events), with nothing but whitespace after it
    /// (Paper's `GsonComponentSerializer.deserialize`). None when it does not parse as one component:
    /// an object needs one content key (a `type` binds alone, a null `type` counts as absent),
    /// `text` must be a string, `extra` a non-empty list, and a style field that is present and
    /// wrong refuses the whole component. An object whose only content key is `index` is refused,
    /// as in vanilla's codec; Horizon follows vanilla there.
    #[access(Metadata)]
    fn text_from_json(&self, json: &str) -> Result<Option<Text>, TextFormError>;
    /// Side: both.
    /// Reads legacy formatting codes (`§a`, `§l`, `§r`...) as the font draws them
    /// (`Style.applyLegacyFormat`; Bukkit's `ChatColor` strings): a colour code resets the
    /// decorations, `§r` resets everything, an unknown code is dropped. `&` codes are not
    /// read; a mod that takes them replaces `&` with `§` first, as
    /// `ChatColor.translateAlternateColorCodes` does. The hex form Bukkit's
    /// `ChatColor.of("#rrggbb")` writes is read too: `§x` and then six `§` plus hex digit
    /// pairs (`§x§f§f§0§0§a§a` is `#ff00aa`, either letter case). It sets that colour and
    /// clears the decorations, as a colour code does; a `§x` without all six pairs is dropped
    /// like an unknown code. The font does not read it, so a `§x` in a name or sign is not
    /// affected: only this call reads it.
    #[access(Metadata)]
    fn text_from_legacy(&self, legacy: &str) -> Result<Text, TextFormError>;
    /// Side: both.
    /// The text as item components and block entities store it (`ComponentSerialization`
    /// to NBT): what `minecraft:custom_name` and each `minecraft:lore` line hold. See
    /// `ItemStack::set_display`.
    #[access(Metadata)]
    #[raw_text]
    fn text_to_nbt(&self, text: &Text) -> Result<Tag, TextFormError>;
    /// Side: both.
    /// The text an item component or a block entity stores (`ComponentSerialization` from
    /// NBT): what `text_to_nbt` writes, read back, so a `minecraft:custom_name` or a
    /// `minecraft:lore` line comes out as a `Text` with its colours and styles. See
    /// `ItemStack::display_name` and `ItemStack::lore`. A plain string is a literal text;
    /// anything that is not one component (an empty list, an object with no content key, a
    /// number) is `Ok(None)`; nesting past the game's limit is `TooDeep`.
    #[access(Metadata)]
    fn text_from_nbt(&self, tag: &Tag) -> Result<Option<Text>, TextFormError>;
}

/// The server host's methods of the `text` area, implemented by the game and reached through [`ServerHost`].
#[horizon_mod_api_macros::host_area]
pub trait TextServerHost {
    /// Side: server.
    /// `Component.getString()`: resolve a component to its plain characters,
    /// including translations, arguments, key names and siblings. Styles do not
    /// contribute characters; literal legacy formatting codes remain in the string,
    /// as in vanilla. Mirrors [`ClientTextClientHost::text_string`] so server hooks
    /// can read plain text from components too.
    #[access(Metadata)]
    fn text_string(&self, text: &Text) -> Result<String, TextFormError>;
    /// Side: server.
    /// Fills in the selector, score and NBT parts of `text` as `/tellraw` and signs do
    /// (`ComponentUtils.resolve`), with `entity` as the source: `@s` is the entity, `@p` is
    /// searched from where it stands, and a score named `*` is its own. Selectors are read
    /// with a game master's permission, whatever the entity's own, so do not pass text that a
    /// player wrote. Other parts and every style are kept. None for a stale handle, a player
    /// in another level than the one in place (as `entity_run_command`), or for a
    /// text vanilla refuses to fill in (a selector that does not parse, a score name that
    /// matches several entities). API @API:resolve_text@.
    #[access(WorldOnly)]
    fn resolve_text(
        &mut self,
        entity: EntityRef,
        text: &Text,
    ) -> Result<Option<Text>, TextFormError>;
}
