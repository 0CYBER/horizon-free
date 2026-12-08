#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveFail {
    TooQuickly,
    Wrongly,
    ClippedIntoBlock,
}
