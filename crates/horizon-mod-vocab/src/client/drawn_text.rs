//! The kinds of text `drawn_text` is asked about.

/// Which text `drawn_text` is about to draw. More may be added, so match with a `_` arm.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum DrawnTextKind {
    /// A player's name in the Tab list, with their team's prefix, suffix and colour, or the
    /// list name the server gave them.
    TabListName,
    /// The `list` objective's number or text beside a name in the Tab list. Not hearts.
    TabListScore,
    /// The Tab list's header, before it is wrapped.
    TabListHeader,
    /// The Tab list's footer, before it is wrapped.
    TabListFooter,
    /// The scoreboard sidebar's title.
    SidebarTitle,
    /// A sidebar line: the holder's name, with their team's prefix and suffix, or the line's
    /// own display name.
    SidebarLine,
    /// The number or text beside a sidebar line; empty under a blank number format.
    SidebarScore,
    /// The text of a text display entity, before it is wrapped.
    TextDisplay,
    /// The action bar, whether the server sent it as action bar text or as a system message
    /// for the action bar.
    #[wire(since = 8)]
    ActionBar,
    /// The title in the middle of the screen. An empty title still shows its subtitle.
    #[wire(since = 8)]
    Title,
    /// The subtitle under a title. It draws only while a title does.
    #[wire(since = 8)]
    Subtitle,
    /// A boss bar's name, above the bar.
    #[wire(since = 8)]
    BossBarName,
}
