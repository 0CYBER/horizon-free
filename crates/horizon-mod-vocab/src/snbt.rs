//! Host-free SNBT conversion for mods.
use crate::Tag;
use horizon_core::nbt::SnbtError as CoreSnbtError;

// no wire: the host-free parser returns diagnostics directly to the calling mod.
/// Why an SNBT value could not be read. The parser reports offsets in UTF-8 bytes.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct SnbtError(CoreSnbtError);

impl SnbtError {
    /// Byte offset in the original text, including any leading whitespace.
    pub fn cursor(&self) -> usize {
        self.0.cursor
    }

    /// Translation key for the parser's diagnostic.
    pub fn key(&self) -> &'static str {
        self.0.key
    }

    /// Arguments for the translation key, in order.
    pub fn args(&self) -> &[String] {
        &self.0.args
    }
}

impl std::fmt::Display for SnbtError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for SnbtError {}

/// Read a single SNBT value (`TagParser.parseFully`) without a host. Any tag value can
/// be the root. The parser allows surrounding whitespace and up to 512 nested containers
/// or built-in calls. A second value is an error. Use [`crate::to_snbt`] to print a tag.
pub fn parse_snbt(text: &str) -> Result<Tag, SnbtError> {
    horizon_core::nbt::parse_snbt_fully(text).map_err(SnbtError)
}
