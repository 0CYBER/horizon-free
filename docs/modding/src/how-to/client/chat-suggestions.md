# Completing chat text

A client mod offers its own completions for what the player types in the chat box, beside the
player names vanilla offers there (`ClientSuggestionProvider.getCustomTabSuggestions`): emoji
codes, channel names, stock phrases. They show in vanilla's suggestion list when the player presses
Tab, and Tab or a click puts one in the box. `chat_suggestions` is for chat text alone; a
command's list takes additions through [`command_suggestions`](#completing-commands).

```rust,ignore
use mod_api::*;

struct Emoji;

const CODES: &[(&str, &str)] = &[(":heart:", "❤"), (":smile:", "😄"), (":star:", "⭐")];

#[mod_api::horizon_mod]
impl Hooks for Emoji {
    fn chat_suggestions(&self, _host: &dyn ClientHost, e: &mut ChatSuggestionsEvent<'_>) {
        // The word the completion replaces: from the last space before the cursor.
        let before: String = e.input.chars().take(e.cursor).collect();
        let word = &before[before.rfind(' ').map_or(0, |space| space + 1)..];
        if word.starts_with(':') {
            for (code, emoji) in CODES {
                if code.starts_with(word) {
                    e.suggestions.push((*emoji).to_owned());
                }
            }
        }
    }
}
```

## When it is asked

- `chat_suggestions` is asked once each time the chat box works out its list for text that doesn't
  start with `/`: the text changed, or the chat opened or resized holding it. It is asked before
  the next key reaches the box, so a Tab right after typing shows your entries, and by the next frame
  for a change no key follows (a click, a paste).
- It is never asked for a command or for blank text.
- `input` is the whole text in the box and `cursor` the cursor, in Unicode scalar characters.

## How the list shows them

- Each entry replaces the word before the cursor: the text from the last space up to the cursor,
  as vanilla's player names do. The text after the cursor stays.
- The game doesn't filter your entries against that word, so push only what fits it. An entry that
  only repeats the word is left out.
- Your entries join vanilla's list as two Brigadier lists merge: one of each, sorted ignoring case.
  Tab then shows the entries that start with the typed word first, as vanilla does.
- Picking one fires `chat_suggestion_applied` with the entry and the replaced range.

## Completing commands

`command_suggestions` adds to the list of a command being typed, the server's commands included,
and describes what is already there. It runs in the chat box and in a command block's box. Use
it to list your server's warp names after `/warp`, or to say what each of the server's own
completions means.

```rust,ignore
use mod_api::*;

struct Warps;

#[mod_api::horizon_mod]
impl Hooks for Warps {
    fn command_suggestions(&self, _host: &dyn ClientHost, e: &mut CommandSuggestionsEvent<'_>) {
        if !e.input.starts_with("/warp ") || e.start != "/warp ".len() {
            return;
        }
        let word = &e.input[e.start..e.cursor];
        for (name, about) in [("spawn", "Where new players land"), ("market", "Player shops")] {
            if name.starts_with(word) {
                let mut completion = Suggestion::new((e.start, e.cursor), name);
                completion.tooltip = Some(about.to_owned());
                e.completions.push(completion);
            }
        }
    }
}
```

- It is asked each time the list for the text is complete: at once for what the client completes
  itself, and when the server's answer arrives for what only it can complete. If that answer never
  comes it is not asked. Nothing is sent to the server for it.
- `input` is the box's whole text; `start` (the word being completed) and `cursor` are byte offsets.
  `offered` is the list so far.
- A completion replaces its `range`. One that writes what an offered one writes gives that one its
  `tooltip`, which shows over the entry under the mouse, as vanilla shows a server's.
- A range that ends past the cursor or cuts a character is left out, and so is one that writes
  nothing new. The game doesn't filter by the typed word.
- A mod can't remove or reorder what the server offered.
