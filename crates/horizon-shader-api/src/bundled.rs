//! The packs built into the game, listed on its Shader Packs page beside the installed ones.
use crate::{MANIFEST, Pack};

/// A built-in pack: its manifest's id, and its files.
pub struct Bundled {
    pub id: &'static str,
    files: &'static [(&'static str, &'static str)],
}

pub const BUNDLED: &[Bundled] = &[Bundled {
    id: "clear_view",
    files: &[
        (
            MANIFEST,
            include_str!("../packs/clear_view/horizon-shaders.toml"),
        ),
        ("grade.wgsl", include_str!("../packs/clear_view/grade.wgsl")),
    ],
}];

impl Bundled {
    pub fn pack(&self) -> Result<Pack, String> {
        let files = self.files.iter();
        Pack::from_files(
            files
                .map(|(name, text)| ((*name).to_owned(), text.as_bytes().to_vec()))
                .collect(),
        )
    }
}
