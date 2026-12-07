//! Pack drop confirmation, its outcome's alerts and selection-preserving list refresh.
use super::*;

/// `CommonLinks.SYMLINK_HELP`, the page `symlink_warning.message.pack` names.
const SYMLINK_HELP: &str = "https://aka.ms/MinecraftSymLinks";

impl OptionsUi {
    /// Whether the resource pack screen is open (not Create World's data packs on the same
    /// page).
    pub fn resource_packs_open(&self) -> bool {
        self.page() == Page::Packs && self.data_pack_dir.is_none()
    }
    /// `PackSelectionScreen.onFilesDrop`: whether a pack screen, Resource Packs or Create
    /// World's Data Packs, is open to ask `pack.dropConfirm` about this drop.
    pub fn drop_pack(
        &mut self,
        path: std::path::PathBuf,
        atlas: &HudAtlas,
        size: (f32, f32),
    ) -> bool {
        if self.page() != Page::Packs {
            return false;
        }
        if self.resource_error.is_none() {
            self.packs(atlas, size).drop_file(path);
        }
        true
    }
    /// The screen `onFilesDrop` opens once the drop's packs are copied:
    /// `createPackSymlinkWarningScreen` when a link was refused, else the
    /// `pack.dropRejected` alert naming the entries that were not packs. A failed copy
    /// with nothing rejected keeps Horizon's `pack.copyFailure` alert in place of
    /// vanilla's toast.
    pub fn show_drop_outcome(&mut self, outcome: &crate::packs::DropOutcome) {
        let (title, message) = if outcome.symlink {
            (
                tr("symlink_warning.title.pack").bold(),
                Text::translate(
                    "symlink_warning.message.pack",
                    &[Text::literal(SYMLINK_HELP)],
                ),
            )
        } else if !outcome.rejected.is_empty() {
            (
                tr("pack.dropRejected.title"),
                Text::translate(
                    "pack.dropRejected.message",
                    &[Text::literal(outcome.rejected.join(", "))],
                ),
            )
        } else if outcome.copy_failed {
            (tr("resourcePack.load_fail"), tr("pack.copyFailure"))
        } else {
            return;
        };
        self.resource_error = Some(message.plain());
        self.resource_error_title = Some(title);
    }
    /// The packs in `resourcepacks/` changed while the pack screen is open
    /// (`PackSelectionScreen`'s directory watcher): the screen is made again over
    /// `infos`, keeping the selection made on it so far.
    pub fn update_pack_infos(&mut self, infos: Vec<crate::pack_screen::PackInfo>) {
        if let Some(p) = self.pack_screen.take()
            && p.changed
        {
            self.pack_selection = p.commit();
            self.pack_reselected = true;
        }
        self.pack_infos = infos;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_screens_receive_drops_and_yes_emits_the_import_request() {
        let atlas = HudAtlas::build(&crate::resource_source::ResourceSource::directory(
            "/nonexistent/horizon-test-assets".into(),
        ))
        .unwrap();
        let size = (480.0, 270.0);
        let mut ui = OptionsUi::default();
        let mut settings = Settings::default();
        assert!(!ui.drop_pack("Ignored.zip".into(), &atlas, size));
        ui.open_at(false, Page::Packs);
        assert!(ui.drop_pack("Pack.zip".into(), &atlas, size));
        // The ConfirmScreen's Yes button, centred at y = height/2 + 15.
        let events = ui.click(
            &mut settings,
            &atlas,
            90.0,
            156.0,
            size,
            [480, 270],
            false,
            false,
        );
        assert!(events.iter().any(|event| matches!(event, Event::ImportPacks(paths) if paths == &[std::path::PathBuf::from("Pack.zip")])));
        // Create World's Data Packs screen asks too, and copies into its own folder:
        // an entry that is no pack opens `pack.dropRejected`.
        ui.data_pack_dir = Some("/nonexistent/horizon-test-datapacks".into());
        assert!(ui.drop_pack("/nonexistent/screenshot.png".into(), &atlas, size));
        let events = ui.click(
            &mut settings,
            &atlas,
            90.0,
            156.0,
            size,
            [480, 270],
            false,
            false,
        );
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, Event::ImportPacks(_)))
        );
        assert!(ui.resource_error.is_some());
        assert_eq!(ui.resource_error_title, Some(tr("pack.dropRejected.title")));
    }
}
