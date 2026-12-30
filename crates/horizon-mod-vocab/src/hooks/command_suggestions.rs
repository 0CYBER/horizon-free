//! The `command_suggestions` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// Completions for a command being typed, in the chat box or a command block's, the server's
    /// commands included: add to the list, and describe what is in it. Asked each time the list
    /// for the text is complete: at once for what the client completes itself, when the server
    /// answers for what only it can complete. It is not asked when that answer never comes, or
    /// for text that isn't a command. Nothing is sent to the server for it.
    ///
    /// `input` is the box's whole text, `start` and `cursor` byte offsets into it: the word being
    /// completed and the cursor. `offered` is the list so far. Push to `completions`: a
    /// [`Suggestion`](crate::Suggestion) replaces its `range` of `input`, normally
    /// `(start, cursor)`. One that writes what an offered one writes adds nothing and gives that
    /// one its `tooltip`, shown as vanilla shows a server's, over the entry the mouse is on. A
    /// range that ends past the cursor or cuts a character is left out. The game does not filter
    /// by what is typed, so push only what fits it. In the chat box, picking one fires
    /// `chat_suggestion_applied`; in a command block's box it does not. Client-side.
    #[hook(
        side = "client",
        contract = "collect",
        out = "completions",
        cancellable = false,
        neoforge = "none (vanilla's CommandSuggestions; NeoForge adds no event)"
    )]
    fn command_suggestions();
}
