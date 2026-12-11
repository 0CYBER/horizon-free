#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClickInput {
    pub miss_time: i32,
    pub right_click_delay: i32,
    pub use_delay: u32,
    pub attack_clicks: u32,
    pub use_clicks: u32,
    pub attack_down: bool,
    pub use_down: bool,
}
