use super::*;

/// The tab bar's geometry over `MenuTabBar.builder(this, width)`: the bar is at most 400
/// wide, centred, and each of the four tabs is an eighth of its inner width rounded up to an
/// even number (`Java`'s integer division before the rounding).
pub(super) fn tab_geometry(w: f32) -> (f32, f32) {
    let width = w.min(400.0) - 28.0;
    let x = (((w - width) / 2.0).floor() / 2.0).ceil() * 2.0;
    let tab = ((width / 4.0).floor() / 2.0).ceil() * 2.0;
    (x, tab)
}

/// `RealmsSettingsTab`'s column: its `GridLayout` gives every cell `padding(8)`
/// (`defaultCellSetting().padding(8)`), and each `CommonLayouts.labeledElement` is a
/// 9-tall label, 4 of spacing, then its 20-tall widget. The region cell's widget is the
/// 9-tall preference line over the 20-tall button; the toggle cell is the button alone.
pub(super) const SETTINGS_CELL_PADDING: f32 = 8.0;
pub(super) const SETTINGS_LABEL_HEIGHT: f32 = 9.0;
pub(super) const SETTINGS_LABEL_SPACING: f32 = 4.0;
pub(super) const SETTINGS_WIDGET_HEIGHT: f32 = 20.0;
/// A plain `labeledElement` cell: (9 + 4 + 20) + padding top and bottom.
const SETTINGS_ROW_HEIGHT: f32 = SETTINGS_LABEL_HEIGHT
    + SETTINGS_LABEL_SPACING
    + SETTINGS_WIDGET_HEIGHT
    + 2.0 * SETTINGS_CELL_PADDING;
/// The region cell: (label 9 + spacing 4 + line 9 + button 20) + padding.
const SETTINGS_REGION_ROW_HEIGHT: f32 = SETTINGS_LABEL_HEIGHT
    + SETTINGS_LABEL_SPACING
    + SETTINGS_LABEL_HEIGHT
    + SETTINGS_WIDGET_HEIGHT
    + 2.0 * SETTINGS_CELL_PADDING;

/// `RealmsSettingsTab`'s row tops relative to the column's own top — name, description,
/// render distance, simulation distance, region, toggle — and the column's height. The
/// two distance rows exist only once the tier answer is there (`createDistanceOption`).
pub(super) fn settings_rows(with_tier: bool) -> ([f32; 6], f32) {
    let mut rows = [0.0; 6];
    rows[1] = SETTINGS_ROW_HEIGHT;
    if with_tier {
        rows[2] = 2.0 * SETTINGS_ROW_HEIGHT;
        rows[3] = 3.0 * SETTINGS_ROW_HEIGHT;
        rows[4] = 4.0 * SETTINGS_ROW_HEIGHT;
        rows[5] = rows[4] + SETTINGS_REGION_ROW_HEIGHT;
    } else {
        rows[4] = 2.0 * SETTINGS_ROW_HEIGHT;
        rows[5] = rows[4] + SETTINGS_REGION_ROW_HEIGHT;
    }
    (
        rows,
        rows[5] + SETTINGS_WIDGET_HEIGHT + 2.0 * SETTINGS_CELL_PADDING,
    )
}

/// `GridLayoutTab.doLayout`'s `FrameLayout.alignInRectangle(..., 0.5F, 1/6F)` inside the
/// tab area below the 24-tall `MenuTabBar` and above the 33-tall footer. Java's `int`
/// cast truncates toward zero, which matters on short windows.
pub(super) fn settings_column_top(h: f32, content_height: f32) -> f32 {
    24.0 + ((h - 24.0 - 33.0 - content_height) / 6.0).trunc()
}

/// `WorldSelectionList.filterAccepts`: the level name or its folder contains the filter,
/// case-insensitively (`String.toLowerCase(Locale.ROOT)`).
pub(super) fn upload_matches(world: &crate::title::WorldEntry, query: &str) -> bool {
    let query = query.to_lowercase();
    query.is_empty()
        || world.name.to_lowercase().contains(&query)
        || world.folder.to_lowercase().contains(&query)
}

/// `RealmsTextureManager.getTexture`: the base64 PNG decoded and resampled to the 64x64
/// `horizon/world-iconN` slot (nearest texel, like `skins::resample_64`).
pub(super) fn template_image(encoded: &str) -> Option<Vec<u8>> {
    let bytes = crate::skins::base64_decode(encoded)?;
    let (width, height, rgba) = crate::hud::decode_image_bytes(&bytes).ok()?;
    resample_icon(width, height, &rgba)
}

/// A cheap identity for a base64 picture, so two images of the same length never share
/// a cache entry.
pub(super) fn encoded_key(encoded: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    encoded.hash(&mut hasher);
    hasher.finish()
}

/// `RealmsWorldSlotButton.State`'s picture, in `extractContents`' order: a minigame's
/// image (or `presets/isles.png` when it has none), the empty frame, a template's own
/// image, or the slot's title panorama.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SlotPicture<'a> {
    Image(&'a str),
    Preset,
    Empty,
    Panorama(&'static str),
}

/// `RealmsWorldSlotButton.State`: `image` is the minigame's `minigameImage` for slot 4
/// and the slot's `templateImage` otherwise (only when its `templateId` is not -1).
pub(super) fn slot_picture(slot: i32, empty: bool, image: Option<&str>) -> SlotPicture<'_> {
    if slot == 4 {
        return image.map_or(SlotPicture::Preset, SlotPicture::Image);
    }
    if empty {
        return SlotPicture::Empty;
    }
    if let Some(image) = image {
        return SlotPicture::Image(image);
    }
    match slot {
        1 => SlotPicture::Panorama("panorama_0"),
        2 => SlotPicture::Panorama("panorama_2"),
        3 => SlotPicture::Panorama("panorama_3"),
        _ => SlotPicture::Empty,
    }
}

/// `TextRenderingUtils.decompose(I18n.get("mco.template.select.none", "%link"), link)`:
/// the translated message's lines, the one holding the `%s` argument split into
/// `before`/`link`/`after`; every other line is whole (`link` is None).
pub(super) fn template_none_lines(text: &str, link: &str) -> Vec<(String, Option<String>, String)> {
    text.replacen("%s", "%link", 1)
        .split('\n')
        .map(|line| match line.split_once("%link") {
            Some((before, after)) => (before.to_owned(), Some(link.to_owned()), after.to_owned()),
            None => (line.to_owned(), None, String::new()),
        })
        .collect()
}

fn resample_icon(width: u32, height: u32, rgba: &[u8]) -> Option<Vec<u8>> {
    let (w, h) = (width as usize, height as usize);
    if w == 0 || h == 0 || rgba.len() < w * h * 4 {
        return None;
    }
    let mut out = vec![0u8; 64 * 64 * 4];
    for y in 0..64 {
        for x in 0..64 {
            let (sx, sy) = (x * w / 64, y * h / 64);
            let source = (sy * w + sx) * 4;
            let target = (y * 64 + x) * 4;
            out[target..target + 4].copy_from_slice(&rgba[source..source + 4]);
        }
    }
    Some(out)
}

/// `PlayerFaceExtractor`/`RealmsUtil.extractPlayerFace`: the head's front 8x8 texels at
/// (8, 8) with the hat layer (40, 8) over them, scaled to the 64x64 slot.
pub(super) fn face_from_skin(skin: &[u8]) -> Option<Vec<u8>> {
    if skin.len() < 64 * 64 * 4 {
        return None;
    }
    let mut out = vec![0u8; 64 * 64 * 4];
    for y in 0..8 {
        for x in 0..8 {
            let base = ((8 + y) * 64 + 8 + x) * 4;
            let hat = ((8 + y) * 64 + 40 + x) * 4;
            let mut texel = [skin[base], skin[base + 1], skin[base + 2], skin[base + 3]];
            let hat_alpha = skin[hat + 3] as u16;
            if hat_alpha > 0 {
                for channel in 0..3 {
                    texel[channel] = ((skin[hat + channel] as u16 * hat_alpha
                        + texel[channel] as u16 * (255 - hat_alpha))
                        / 255) as u8;
                }
                texel[3] = 255;
            }
            for dy in 0..8 {
                for dx in 0..8 {
                    let target = ((y * 8 + dy) * 64 + x * 8 + dx) * 4;
                    out[target..target + 4].copy_from_slice(&texel);
                }
            }
        }
    }
    Some(out)
}

/// Upload a decoded 64x64 picture into a `horizon/world-iconN` atlas slot (the slots the
/// title world list uses) and name its sprite. `None` when the atlas has no such slot.
pub(super) fn icon_sprite(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    slot: usize,
    rgba: &[u8],
) -> Option<String> {
    let sprite = format!("horizon/world-icon{}", slot % crate::hud::WORLD_ICON_SLOTS);
    let rect = atlas.sprites.get(&sprite)?;
    batch.patches.push(crate::font::Patch {
        x: (rect.u0 * atlas.width as f32).round() as u32,
        y: (rect.v0 * atlas.height as f32).round() as u32,
        width: 64,
        height: 64,
        rgba: rgba.to_vec(),
    });
    Some(sprite)
}

/// `RealmsSubscriptionTab.daysLeftPresentation`: what the days-left line says, in the
/// caller's language; empty when nothing is left to say.
pub(super) fn days_left_text(days_left: i32, expired: bool) -> String {
    let t = crate::lang::get;
    if days_left < 0 && expired {
        return t("mco.configure.world.subscription.expired");
    }
    if days_left <= 1 {
        return t("mco.configure.world.subscription.less_than_a_day");
    }
    let (months, days) = (days_left / 30, days_left % 30);
    match (months > 0, days > 0) {
        (true, true) => crate::lang::tr(
            "mco.configure.world.subscription.remaining.months.days",
            &[&months, &days],
        ),
        (true, false) => crate::lang::tr(
            "mco.configure.world.subscription.remaining.months",
            &[&months],
        ),
        (false, true) => {
            crate::lang::tr("mco.configure.world.subscription.remaining.days", &[&days])
        }
        (false, false) => String::new(),
    }
}

/// `RealmsUtil.convertToAgePresentationFromInstant`: "now", seconds, minutes, hours or days
/// ago, from an epoch-millisecond stamp. The clock is the wall clock, not the animation
/// clock `hud_overlays::now_ms` (that one counts from the process start).
pub(super) fn age_presentation(epoch_millis: i64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    age_text(now - epoch_millis)
}

pub(super) fn age_text(diff: i64) -> String {
    if diff < 0 {
        return crate::lang::get("mco.time.now");
    }
    let seconds = diff / 1000;
    let key = if seconds < 60 {
        ("mco.time.secondsAgo", seconds)
    } else if seconds < 3600 {
        ("mco.time.minutesAgo", seconds / 60)
    } else if seconds < 86400 {
        ("mco.time.hoursAgo", seconds / 3600)
    } else {
        ("mco.time.daysAgo", seconds / 86400)
    };
    crate::lang::tr(key.0, &[&key.1 as &dyn std::fmt::Display])
}

/// `RealmsBackupScreen.Entry.populateChangeList`: each backup's metadata keys that differ
/// from the older backup (or are missing there); the last backup has none. An `uploaded`
/// key's value is the backup's short date.
pub(super) fn backup_changes(backups: &[Backup]) -> Vec<std::collections::HashMap<String, String>> {
    let mut out = Vec::with_capacity(backups.len());
    for (index, backup) in backups.iter().enumerate() {
        let mut changes = std::collections::HashMap::new();
        if index + 1 < backups.len() {
            let older = &backups[index + 1];
            for (key, value) in &backup.metadata {
                if let Some(old) = older.metadata.get(key)
                    && !key.contains("uploaded")
                    && old == value
                {
                    continue;
                }
                if key.contains("uploaded") {
                    changes.insert(key.clone(), short_date_text(backup.last_modified));
                } else {
                    changes.insert(key.clone(), value.clone());
                }
            }
        }
        out.push(changes);
    }
    out
}

/// `RealmsBackupInfoScreen.BackupInfoListEntry.translateKey`.
pub(super) fn backup_info_key(key: &str) -> String {
    let t = crate::lang::get;
    let candidate = match key {
        "template_name" => "mco.backup.entry.templateName",
        "game_difficulty" => "mco.backup.entry.gameDifficulty",
        "name" => "mco.backup.entry.name",
        "game_server_version" => "mco.backup.entry.gameServerVersion",
        "uploaded" => "mco.backup.entry.uploaded",
        "enabled_packs" => "mco.backup.entry.enabledPack",
        "description" => "mco.backup.entry.description",
        "game_mode" => "mco.backup.entry.gameMode",
        "seed" => "mco.backup.entry.seed",
        "world_type" => "mco.backup.entry.worldType",
        _ => "mco.backup.entry.undefined",
    };
    t(candidate)
}

/// `RealmsBackupInfoScreen.checkForSpecificMetadata`: game modes and difficulties by the
/// index the service stored, world types by their name; everything else literal.
pub(super) fn backup_info_value(key: &str, value: &str) -> String {
    let t = crate::lang::get;
    let lower = key.to_lowercase();
    if lower.contains("game") && lower.contains("mode") {
        return value
            .parse::<usize>()
            .ok()
            .and_then(|index| GAME_MODES.get(index))
            .map(|key| t(key))
            .unwrap_or_else(|| t("mco.backup.unknown"));
    }
    if lower.contains("game") && lower.contains("difficulty") {
        return value
            .parse::<usize>()
            .ok()
            .and_then(|index| DIFFICULTIES.get(index))
            .map(|key| t(key))
            .unwrap_or_else(|| t("mco.backup.unknown"));
    }
    if key == "world_type" {
        let name = match value.to_uppercase().as_str() {
            "NORMAL" => "normal",
            "MINIGAME" => "minigame",
            "ADVENTUREMAP" => "adventureMap",
            "EXPERIENCE" => "experience",
            "INSPIRATION" => "inspiration",
            _ => return t("mco.backup.entry.worldType.unknown"),
        };
        return t(&format!("mco.backup.entry.worldType.{name}"));
    }
    value.to_owned()
}

/// `RealmsSubscriptionTab.localPresentation`: the start date in the player's own local
/// time. The process has no locale to format with, so the shape is fixed (`%Y-%m-%d`)
/// where vanilla asks for the locale's medium date.
/// `Util.localizedDateFormatter(FormatStyle.MEDIUM)` — `DateTimeFormatter
/// .ofLocalizedDateTime`: each locale's medium date-time shape. The port has no
/// locale database, so the language's shape comes from this table (zh's medium
/// date-time is `2026年11月6日 12:16:04`), with an ISO fallback.
pub(super) fn start_date_text(epoch_millis: i64) -> String {
    let Some(time) = chrono::DateTime::from_timestamp_millis(epoch_millis) else {
        return String::new();
    };
    let time = time.with_timezone(&chrono::Local);
    let format = match crate::lang::code().as_str() {
        "zh_cn" | "zh_tw" | "lzh" => "%Y年%-m月%-d日 %H:%M:%S",
        "ja_jp" => "%Y/%-m/%-d %H:%M:%S",
        _ => "%Y-%m-%d %H:%M:%S",
    };
    time.format(format).to_string()
}

/// `RealmsEditInviteCodeScreen.DATE_FORMAT`: `Util.localizedDateFormatter(SHORT)`. The
/// port has no locale database, so each language's short shape is spelled out with an
/// ISO fallback (vanilla itself formats per locale).
pub(super) fn short_date_text(epoch_millis: i64) -> String {
    let Some(time) = chrono::DateTime::from_timestamp_millis(epoch_millis) else {
        return String::new();
    };
    let time = time.with_timezone(&chrono::Local);
    let format = match crate::lang::code().as_str() {
        "zh_cn" | "zh_tw" | "lzh" | "ja_jp" => "%Y/%-m/%-d %H:%M",
        "en_us" => "%-m/%-d/%y %-I:%M %p",
        _ => "%Y-%m-%d %H:%M",
    };
    time.format(format).to_string()
}

/// One 200-wide column line of the subscription tab.
pub(super) fn subscription_label(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    x: f32,
    y: f32,
    text: &str,
    color: u32,
) {
    batch.text(atlas, text, x, y, color, true);
}

/// `RealmsPdpScreen`'s list: the trial header (no picture) and the three features, each
/// with its 80x45 picture and the text beside it. The header's subtitle
/// (`mco.pdp.trial.description`, with `icon/trial_available`) is shown only when the service
/// says a trial is available (`trialAvailabilityTask`).
pub(super) fn pdp_entries() -> [(&'static str, &'static str, &'static [&'static str]); 4] {
    [
        ("", "mco.pdp.trial.title", &["mco.pdp.trial.description"]),
        (
            "gui/realms/friends",
            "mco.pdp.friends.title",
            &["mco.pdp.friends.description"],
        ),
        (
            "gui/realms/minigames",
            "mco.pdp.minigames.title",
            &["mco.pdp.minigames.description"],
        ),
        (
            "gui/realms/private_server",
            "mco.pdp.private.title",
            &[
                "mco.pdp.private.backups",
                "mco.pdp.private.easyToManage",
                "mco.pdp.private.worldSlots",
                "mco.pdp.private.secure",
            ],
        ),
    ]
}

/// `RealmsPdpScreen.AbstractPdpEntry.getNarration`'s lines: the title and its descriptions,
/// a line each (`CommonComponents.joinLines`), the trial's only with a trial available.
pub(super) fn pdp_row_lines(row: usize, trial: bool) -> Vec<String> {
    let (_, title, descriptions) = pdp_entries()[row];
    let mut lines = vec![crate::lang::get(title)];
    // `PdpList`'s header carries the trial description only with a trial available.
    if title != "mco.pdp.trial.title" || trial {
        lines.extend(descriptions.iter().map(|key| crate::lang::get(key)));
    }
    lines
}

/// `RealmsPdpScreen.AbstractPdpEntry.getNarration`: `narrator.select` of those lines.
pub(super) fn pdp_row_narration(row: usize, trial: bool) -> String {
    crate::screen_narrator::translate("narrator.select", &[&pdp_row_lines(row, trial).join("\n")])
}

pub(super) fn wrap_lines(text: &str, atlas: &HudAtlas, width: f32) -> Vec<String> {
    crate::multiplayer::wrap(text, width, atlas)
}
pub(super) fn centered(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    text: &str,
    cx: f32,
    y: f32,
    color: u32,
) {
    let w = HudBatch::text_width(atlas, text);
    batch.text(atlas, text, cx - (w / 2.0).floor(), y, color, true);
}

/// `RealmsResetWorldScreen.init`'s grid: three 60-wide tiles with 16 padding a side, and a
/// 16-tall spacer between the two rows (`FrameButton` is 60 wide and 69 tall: the button
/// plus its 9-tall label). The contents frame starts at `min(63, h - 187)`.
pub(super) fn reset_content_y(h: f32) -> f32 {
    63.0_f32.min(h - 187.0)
}

pub(super) fn reset_tile(cx: f32, top: f32, i: usize) -> (f32, f32) {
    let column = (i % 3) as f32;
    let row = (i / 3) as f32;
    (cx - 122.0 + column * 92.0, top + row * 85.0)
}

/// `Unit.humanReadable`: binary units, a tenth at GB (`mco.upload.failed.too_big`), rounded
/// half-up with Java's fixed-point formatter.
pub(super) fn human_readable(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    let decimals = usize::from(unit == UNITS.len() - 1);
    format!(
        "{} {}",
        horizon_core::java_number::format_fixed(value, decimals),
        UNITS[unit]
    )
}

/// Realms upload/download percentage text (`String.format(Locale.ROOT, "%.1f", fraction * 100.0)`).
pub(super) fn transfer_percent(fraction: f64) -> String {
    horizon_core::java_number::format_fixed(fraction * 100.0, 1)
}

/// The row `y` falls on in a list that starts at `top` and has scrolled `offset` pixels.
pub(super) fn row_at(
    x: f32,
    y: f32,
    w: f32,
    top: f32,
    bottom: f32,
    height: f32,
    offset: f32,
) -> Option<usize> {
    let rx = ((w - ROW_WIDTH) / 2.0).floor();
    if y < top || y >= bottom || x < rx || x > rx + ROW_WIDTH {
        return None;
    }
    let row = (y - top - 2.0 + offset) / height;
    (row >= 0.0).then(|| row.floor() as usize)
}

// AbstractSelectionList draws the two tiled edges above and below the list.
pub(super) fn draw_list_panel(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    w: f32,
    top: f32,
    bottom: f32,
) {
    crate::ui::list_background(batch, atlas, top, bottom, false);
    for (sprite, y) in [
        ("gui/header_separator", top - 2.0),
        ("gui/footer_separator", bottom),
    ] {
        crate::ui::tiled_sized(batch, atlas, sprite, 0.0, y, w, 2.0, [32.0, 2.0], u32::MAX);
    }
}

pub(super) fn loading_dots() -> &'static str {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    ["O o o", "o O o", "o o O", "o O o"][(millis / 300 % 4) as usize]
}

/// `Entry.extractClampedString`: the string cut to `max` pixels — vanilla cuts with
/// `plainSubstrByWidth` into the space `width("... ")` leaves and appends the dots.
pub(super) fn clamp_text(atlas: &HudAtlas, text: &str, max: f32) -> String {
    if max <= 0.0 || HudBatch::text_width(atlas, text) <= max {
        return text.to_owned();
    }
    let room = max - HudBatch::text_width(atlas, "... ");
    let mut cut = String::new();
    for ch in text.chars() {
        let mut candidate = cut.clone();
        candidate.push(ch);
        if HudBatch::text_width(atlas, &candidate) > room {
            break;
        }
        cut = candidate;
    }
    format!("{cut}...")
}

/// `RealmsScreen.realmsLogo`: `ImageWidget.texture(128, 34, LOGO_LOCATION, 128, 64)` —
/// the top half of `textures/gui/title/realms.png` at 128×34.
pub(super) fn realms_logo(batch: &mut HudBatch, atlas: &HudAtlas, cx: f32, y: f32) {
    batch.sprite_region(
        atlas,
        "gui/title/realms",
        [cx - 64.0, y, 128.0, 34.0],
        128.0,
        64.0,
    );
}

/// `RealmsMainScreen.updateLayout`'s footer height: the two-row grid (44) plus its 22
/// of padding when the list shows, the single row's 20 otherwise. `FrameLayout` centres
/// the grid, so the rows sit 11 into the area - LIST at h-55/h-31, otherwise h-31.
pub(super) fn main_footer_h(state: LayoutState) -> f32 {
    if state == LayoutState::List {
        66.0
    } else {
        42.0
    }
}

/// `RealmsLongRunningMcoTaskScreen`'s centered stack (`FrameLayout.centerInRectangle`):
/// the logo 34 tall, the 28-tall `LoadingDotsWidget` with 10 above and 30 below
/// (`paddingTop(10).paddingBottom(30)`), then the 150×20 Cancel button — 122 in all.
pub(super) fn task_stack_top((_, h): (f32, f32)) -> f32 {
    ((h - 122.0) / 2.0).floor()
}
