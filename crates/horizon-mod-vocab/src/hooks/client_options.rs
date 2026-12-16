pub trait Notes {
    #[notes = r#"## Option snapshots

`ClientHost::graphics_options()`, `gui_options()`, `chat_options()` and `audio_options()` each
return a copy of one group of the player's preferences, even outside a world, like
`input_options()`. Read again after the settings change; an older snapshot stays unchanged.
A zoom, brightness, HUD or chat mod reads these instead of keeping its own copy of the player's
choices. The fields are documented in the API reference.

`ClientHost::set_client_option()` changes one of those fields at a time with the vanilla
validation and side effects. It takes a `ClientOption` and a `ClientOptionValue`; the value
type must match the option (bool, integer, decimal or text). A refused value returns
`ClientOptionError` and leaves the player's setting alone."#]
    fn client_options_note0();
}
