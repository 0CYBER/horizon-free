//! The small option value labels (`generic`, `percent`, `on_off`, `chat_px`,
//! `chat_delay_label`) and `Options.chatDelay`'s slider mapping.
use super::*;
use horizon_core::java_number::format_fixed;

pub(crate) fn generic(caption: &str, value: Text) -> Text {
    Text::translate("options.generic_value", &[tr(caption), value])
}
pub(crate) fn on_off(v: bool) -> Text {
    tr(if v { "options.on" } else { "options.off" })
}
pub(crate) fn chat_px(caption: &str, px: f32) -> Text {
    Text::translate(
        "options.pixel_value",
        &[tr(caption), Text::literal((px as i32).to_string())],
    )
}
/// `Options.percentValueLabel`: the caption and the value as a whole
/// percent, the double widened from the stored option (`(int)(value * 100)`).
/// Narrowing to `f32` first would truncate some doubles a whole percent low
/// (0.7 reads 69%).
pub(crate) fn percent(caption: &str, value: f64) -> Text {
    Text::translate_with_fallback(
        "options.percent_value",
        "%s: %s%%",
        &[
            tr(caption),
            Text::literal(((value * 100.0) as i32).to_string()),
        ],
    )
}
/// `Options.chatDelay`'s message: `options.chat.delay_none` at zero, else
/// `options.chat.delay` with the delay to one decimal (`%.1f` seconds).
pub(crate) fn chat_delay_label(s: &Settings) -> Text {
    let value = s.file.double("chatDelay");
    if value <= 0.0 {
        Text::translate("options.chat.delay_none", &[])
    } else {
        Text::translate_with_fallback(
            "options.chat.delay",
            "Chat Delay: %s second(s)",
            &[Text::literal(format_fixed(value, 1))],
        )
    }
}
/// `IntRange(0, 60).toSliderValue` on the stored seconds (`xmap(v / 10.0)`):
/// the tenth-of-a-second step over the slider's 60.
pub(crate) fn kind(value: f64) -> Kind {
    Kind::Slider(((value * 10.0).floor() / 60.0).clamp(0.0, 1.0) as f32)
}
/// `IntRange(0, 60).fromSliderValue` then `xmap`'s `/ 10.0`:
/// floor(map(v, 0, 1, 0, 61)), the last step capped at 60, in tenths.
pub(crate) fn from_slider(v: f32) -> f64 {
    // The step becomes f64 before the division: `9 / 10` in f32 is
    // `0.8999…`, which the file validator then truncates to `0.8`.
    let step = (v.clamp(0.0, 1.0) * 61.0).floor().min(60.0);
    f64::from(step) / 10.0
}
/// `Options.chatDelay.set`: the slider's value as the stored seconds. The
/// typed field moves with it: gameplay reads `chat_delay`, and `to_file`
/// would otherwise overwrite the slider's value with the stale typed one.
pub(crate) fn set(s: &mut Settings, v: f32) {
    s.chat_delay = from_slider(v);
    s.file
        .set("chatDelay", crate::options_file::V::Double(s.chat_delay));
}
