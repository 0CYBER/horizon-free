//! The `drawn_text` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// A text the game is about to draw in the Tab list, the scoreboard sidebar, a text display, the
    /// action bar, a title or a boss bar (`kind` says which), asked each frame it is drawn. `text`
    /// arrives holding what the game would draw, legacy `§` codes already turned into styles; change
    /// it to draw something else. Widths, wrapping and backgrounds are measured from your text. Only
    /// the drawing changes: what the client stores, sends and returns from `client_tab_list`,
    /// `client_sidebar`, `client_display_text`, `client_titles` and `client_boss_bars` stays as the
    /// server sent it, and so do the Tab list's order and what the narrator says. An empty text
    /// draws nothing in its place, except that an emptied title keeps its subtitle and, with the
    /// text background option on, its small backdrop; an empty text display is not drawn. A text the
    /// API's text form cannot hold is not asked about, and neither is an empty text display, a tab
    /// list that is not showing, a title or action bar that has run out, or a text display out of
    /// view. A call does not mean the text ends up on screen: a spectator's Tab score, or a text
    /// display culled at its glyphs, can still be asked about. Client-side.
    #[notes = r##"## Drawn text

`drawn_text(kind, text)` replaces text as it is drawn where `client_chat_received`, `render_name_tag` and tooltips don't reach: Tab list names, scores, header and footer, the sidebar's title, lines and the number or text beside them, text display entities, the action bar, the title, the subtitle and boss bar names. It is asked on every frame that draws the text, so a changed answer shows on the next frame. `text` is a component tree: a name is often split between a team prefix, the name and a suffix, so walk `children` too. Leave text you don't recognise as it is.

With no listener each surface pays one `listened` check and draws as before. The action bar, title, subtitle and boss bar names are converted and asked about on every frame they show. With a listener the Tab list compares the answers to its last layout and lays out again only when one changes; a text display rebuilds its glyphs only when its answer changes."##]
    #[hook(
        side = "client",
        contract = "listen",
        cancellable = false,
        neoforge = "none (Java mods mix into PlayerTabOverlay, Hud and TextDisplayRenderer)"
    )]
    fn drawn_text(kind: DrawnTextKind, text: &mut Text);
}
