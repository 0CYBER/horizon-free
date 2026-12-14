// The draw-side records `DrawContext::widget_button_with_sprites` and `DrawContext::widget_text_field` take
// and answer, and the focused box `Hooks::screen_char_typed_pre` hands over.
pub use crate::client::widgets::{ButtonSprites, TextEdit, TextFieldLayout, TextFieldView};
