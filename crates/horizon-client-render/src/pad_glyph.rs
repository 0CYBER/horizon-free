//! A controller button as the player sees it: Horizon's own art where the pad's family has one
//! (`assets/horizon/textures/gui/controller/`, which a resource pack can replace), else the label
//! printed on the pad, in its colour, on a dark key. Gameplay and menu prompts ask for what the
//! button does (`GlyphOf`) in the player's [`Glyphs`], through the registered
//! [`GlyphProvider`]. [`Glyph::physical`] instead documents a physical button, independent of
//! the roles assigned to it.
use crate::gamepad::{Button, GlyphOf, GlyphStyle, MenuJob, PadSettings};
use crate::hud::{HudAtlas, HudBatch, rgba};
use crate::pad_cursor;

/// Prepare fixed-size copies of static controller images for GUI scale 1.
/// Names are tracked explicitly so a pack's own `@1x` sprite is never consumed.
pub(crate) fn scale_one_images(
    images: &[(String, u32, u32, Vec<u8>)],
    animated: &[String],
) -> (
    Vec<(String, u32, u32, Vec<u8>)>,
    std::collections::HashMap<String, String>,
) {
    let mut copies = Vec::new();
    let mut names = std::collections::HashMap::new();
    for (name, w, h, data) in images {
        if !name.starts_with("horizon:gui/controller/")
            || animated.contains(name)
            || name == pad_cursor::SPRITE
            || *w == 0
            || *h <= DRAWN_HEIGHT as u32
            || data.len() != (*w as usize) * (*h as usize) * 4
        {
            continue;
        }
        let tall = DRAWN_HEIGHT as u32;
        let wide =
            ((u64::from(*w) * u64::from(tall) + u64::from(*h) / 2) / u64::from(*h)).max(1) as u32;
        let mut copy_name = format!("{name}@1x");
        while images.iter().any(|image| image.0 == copy_name) || names.contains_key(&copy_name) {
            copy_name.push_str("@1x");
        }
        copies.push((
            copy_name.clone(),
            wide,
            tall,
            crate::hud::resample_rgba(data, *w, *h, wide, tall),
        ));
        names.insert(copy_name, name.clone());
    }
    (copies, names)
}

/// The art's height as drawn, in GUI pixels. Its texture is twice that, so it maps pixel for pixel
/// at GUI scale 2 and to whole pixels at 4; at scale 1 the atlas packs a copy already filtered to
/// the size it shows there (`HudAtlas::at_scale_one`), which [`draw_tinted`] prefers.
const DRAWN_HEIGHT: f32 = 16.0;
/// The clear edge the art has all round.
const MARGIN: f32 = 2.0;
/// How tall a glyph shows, art or key: the text line and 2 above and below it.
pub const HEIGHT: f32 = DRAWN_HEIGHT - 2.0 * MARGIN;
/// How wide a face button's art shows; a declared button's label leaves it room.
pub const FACE_WIDTH: f32 = 12.0;

/// A picture of a button in a family (Auto reads as Xbox, as `Button::label` has it). Every family
/// has its own file for every button, some of them a copy of another's until theirs is drawn.
struct Art {
    family: GlyphStyle,
    button: Button,
    /// The atlas sprite: where a pack's own file lands.
    sprite: &'static str,
    png: &'static [u8],
}

macro_rules! art {
    ($($family:ident $button:ident $file:literal,)*) => {
        &[$(Art {
            family: GlyphStyle::$family,
            button: Button::$button,
            sprite: concat!("horizon:gui/controller/", $file),
            png: include_bytes!(concat!(
                "../../horizon-client/assets/horizon/textures/gui/controller/",
                $file,
                ".png"
            )),
        },)*]
    };
}

/// All the art. A new picture is one line here and its file: a button not listed is text, and a
/// picture is measured from its texture, so it can be as wide as it needs.
static ART: &[Art] = art![
    Xbox South "xb_a",
    Xbox East "xb_b",
    Xbox West "xb_x",
    Xbox North "xb_y",
    Xbox LeftBumper "xb_lb",
    Xbox RightBumper "xb_rb",
    Xbox LeftTrigger "xb_lt",
    Xbox RightTrigger "xb_rt",
    Xbox Select "xb_view",
    Xbox Start "xb_menu",
    Xbox LeftStick "xb_l3",
    Xbox RightStick "xb_r3",
    Xbox DPadUp "xb_up",
    Xbox DPadDown "xb_down",
    Xbox DPadLeft "xb_left",
    Xbox DPadRight "xb_right",
    PlayStation South "psx_cross",
    PlayStation East "psx_circle",
    PlayStation West "psx_square",
    PlayStation North "psx_triangle",
    PlayStation LeftBumper "psx_l1",
    PlayStation RightBumper "psx_r1",
    PlayStation LeftTrigger "psx_l2",
    PlayStation RightTrigger "psx_r2",
    PlayStation Select "psx_create",
    PlayStation Start "psx_options",
    PlayStation LeftStick "psx_l3",
    PlayStation RightStick "psx_r3",
    PlayStation DPadUp "psx_up",
    PlayStation DPadDown "psx_down",
    PlayStation DPadLeft "psx_left",
    PlayStation DPadRight "psx_right",
    Nintendo South "nx_b",
    Nintendo East "nx_a",
    Nintendo West "nx_y",
    Nintendo North "nx_x",
    Nintendo LeftBumper "nx_l",
    Nintendo RightBumper "nx_r",
    Nintendo LeftTrigger "nx_zl",
    Nintendo RightTrigger "nx_zr",
    Nintendo Select "nx_minus",
    Nintendo Start "nx_plus",
    Nintendo LeftStick "nx_l3",
    Nintendo RightStick "nx_r3",
    Nintendo DPadUp "nx_up",
    Nintendo DPadDown "nx_down",
    Nintendo DPadLeft "nx_left",
    Nintendo DPadRight "nx_right",
    Nintendo C "nx_c",
    Nintendo GL "nx_gl",
    Nintendo GR "nx_gr",
    Steam South "st_a",
    Steam East "st_b",
    Steam West "st_x",
    Steam North "st_y",
    Steam LeftBumper "st_l1",
    Steam RightBumper "st_r1",
    Steam LeftTrigger "st_l2",
    Steam RightTrigger "st_r2",
    Steam Select "st_view",
    Steam Start "st_menu",
    Steam LeftStick "st_l3",
    Steam RightStick "st_r3",
    Steam DPadUp "st_up",
    Steam DPadDown "st_down",
    Steam DPadLeft "st_left",
    Steam DPadRight "st_right",
    Steam L4 "st_l4",
    Steam L5 "st_l5",
    Steam R4 "st_r4",
    Steam R5 "st_r5",
];

/// Which glyph shows an action, and where its picture comes from: the provider the engine's
/// widgets, `hud_kit` hints, the settings shell and the on-screen keyboard ask, through
/// [`Glyph::of`] and [`Glyph::menu`] and the drawing below (spec #14205, the glyph provider).
/// A platform crate registers one ([`register_provider`]) before the game starts; with none
/// registered, a glyph is its printed label on a dark key, as a keyboard label shows.
/// Horizon's own provider is the one
/// `install` registers; it moves to the platform crate with the rest of the controllers.
pub trait GlyphProvider: Sync {
    /// The part that shows `of` under these settings; none while the action is unbound. The
    /// default is the player's binding, or the menu job's part.
    fn part(&self, of: GlyphOf, settings: &PadSettings) -> Option<Button> {
        match of {
            GlyphOf::Bound(_) => of.button(settings),
            GlyphOf::Menu(job) => Some(self.menu_part(job)),
        }
    }
    /// The part that does a menu job. Menus aren't rebindable, so it is always there.
    fn menu_part(&self, job: MenuJob) -> Button {
        job.button()
    }
    /// How wide a face button's glyph shows, in GUI pixels: the room a declared button's
    /// label leaves it.
    fn face_width(&self) -> f32 {
        FACE_WIDTH
    }
    /// The atlas sprite of `button` in `family`, if the provider has a picture of it.
    fn sprite(&self, family: GlyphStyle, button: Button) -> Option<&'static str>;
    /// How wide that picture shows, in GUI pixels.
    fn width(&self, family: GlyphStyle, button: Button) -> Option<f32>;
    /// The pictures for the atlas: each `(sprite, width, height, RGBA texels)`.
    fn images(&self) -> Vec<(String, u32, u32, Vec<u8>)>;
}

static PROVIDER: horizon_hooks::glyphs::Slot<dyn GlyphProvider> =
    horizon_hooks::glyphs::Slot::new();

/// Registers the glyph provider, before the game starts (as `horizon_hooks::register`). The
/// first one registered is used; a later call, once the engine has asked, is refused.
pub fn register_provider(
    provider: &'static dyn GlyphProvider,
) -> Result<(), horizon_hooks::TooLate> {
    PROVIDER.register(provider)
}

/// Registers Horizon's own glyph provider.
pub fn install() {
    if let Err(e) = register_provider(&HorizonGlyphs) {
        log::error!("Controllers: their glyph provider came too late: {e}");
    }
}

/// The registered provider. Unit tests and crates built with `test-support` always have Horizon's.
fn provider() -> Option<&'static dyn GlyphProvider> {
    let registered = PROVIDER.get();
    #[cfg(any(test, feature = "test-support"))]
    let registered = registered.or(Some(&HorizonGlyphs));
    registered
}

/// The part that shows `of`: the provider's answer, or the binding itself with none
/// registered, drawn as its label.
fn part_of(
    provider: Option<&dyn GlyphProvider>,
    of: GlyphOf,
    settings: &PadSettings,
) -> Option<Button> {
    match provider {
        Some(provider) => provider.part(of, settings),
        None => of.button(settings),
    }
}

/// How wide a face button's glyph shows, as the provider answers; with none registered, the
/// label key's room ([`FACE_WIDTH`]), so a declared button's label still clears it.
pub fn face_width() -> f32 {
    provider().map_or(FACE_WIDTH, |provider| provider.face_width())
}

/// Horizon's own glyphs: the player's bindings, and [`ART`].
struct HorizonGlyphs;

impl GlyphProvider for HorizonGlyphs {
    fn sprite(&self, family: GlyphStyle, button: Button) -> Option<&'static str> {
        find(button, family).map(|art| art.sprite)
    }
    fn width(&self, family: GlyphStyle, button: Button) -> Option<f32> {
        find(button, family).map(art_width)
    }
    fn images(&self) -> Vec<(String, u32, u32, Vec<u8>)> {
        ART.iter()
            .map(|art| (art.sprite, art.png))
            .map(|(name, png)| {
                let (w, h, pixels) = decode(png).expect("Horizon's controller art is PNG");
                (name.to_owned(), w, h, pixels)
            })
            .collect()
    }
}

/// The glyphs a player sees: a pad family's art, and whether a Nintendo pad goes by its letters.
/// Opaque: it is only made from the settings and the pad (`of`), or by the one named exception
/// (`unheld`), so nothing can drop the letter setting. Letter mode is part of it, and callers
/// never handle it: the game already reads such a pad as parts (`PadState::by_letter`), and a
/// glyph shows the button that plays its part.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Glyphs {
    family: GlyphStyle,
    letters: bool,
}

impl Default for Glyphs {
    /// The glyphs of the default settings for a pad of no known maker, before any pad is read.
    fn default() -> Self {
        Self::of(&PadSettings::default(), GlyphStyle::Auto)
    }
}

impl Glyphs {
    /// The glyphs for a pad of `family` under the player's settings: the family they chose, else
    /// the pad's, going by letters when the pad does (`PadSettings::by_letter`) and the glyphs
    /// are Nintendo's.
    pub fn of(settings: &PadSettings, family: GlyphStyle) -> Self {
        let shown = settings.glyphs.resolve(family);
        Self {
            family: shown,
            letters: shown == GlyphStyle::Nintendo && settings.by_letter(family),
        }
    }
    /// The glyphs for a pad of `family` by the buttons' places, whatever the letter setting. Only
    /// for a question a controller nobody holds yet answers (splitscreen's join and
    /// lost-controller prompts): it isn't playing, so its letters aren't read yet
    /// (docs/controllers.md, Nintendo pads).
    pub fn unheld(settings: &PadSettings, family: GlyphStyle) -> Self {
        Self {
            family: settings.glyphs.resolve(family),
            letters: false,
        }
    }
    /// The family the art comes from, for naming it ("Glyphs in use").
    pub fn family(self) -> GlyphStyle {
        self.family
    }
    /// The family whose print shows `part`, and the button on the pad that plays it: the one
    /// place letter mode turns a part into a physical button (`Button::by_letter`, as input is
    /// read).
    fn on_pad(self, part: Button) -> (GlyphStyle, Button) {
        let button = if self.letters { part.by_letter() } else { part };
        (self.family, button)
    }
}

/// A glyph ready to draw: a bound action or a menu job in a player's [`Glyphs`], or the physical
/// button itself when a prompt explicitly documents its position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Glyph {
    part: Button,
    glyphs: Glyphs,
}

impl Glyph {
    /// The glyph for `of` on these settings, in `glyphs`, as the registered provider answers
    /// ([`GlyphProvider::part`]). None while a gameplay action is unbound.
    pub fn of(of: GlyphOf, settings: &PadSettings, glyphs: Glyphs) -> Option<Self> {
        Self::of_from(provider(), of, settings, glyphs)
    }
    fn of_from(
        provider: Option<&dyn GlyphProvider>,
        of: GlyphOf,
        settings: &PadSettings,
        glyphs: Glyphs,
    ) -> Option<Self> {
        let part = part_of(provider, of, settings)?;
        Some(Self { part, glyphs })
    }
    /// A menu job's glyph, as the registered provider answers
    /// ([`GlyphProvider::menu_part`]): menus aren't rebindable, so it is always there.
    pub fn menu(job: MenuJob, glyphs: Glyphs) -> Self {
        Self::menu_from(provider(), job, glyphs)
    }
    fn menu_from(provider: Option<&dyn GlyphProvider>, job: MenuJob, glyphs: Glyphs) -> Self {
        Self {
            part: provider.map_or_else(|| job.button(), |provider| provider.menu_part(job)),
            glyphs,
        }
    }
    /// The artwork of an actual button by position, not the action it plays. An already resolved
    /// physical button must not be turned back into a Nintendo letter role.
    pub fn physical(button: Button, family: GlyphStyle) -> Self {
        Self {
            part: button,
            glyphs: Glyphs {
                family,
                letters: false,
            },
        }
    }
    /// The artwork family and button position the glyph depicts, after any letter remap.
    pub fn art_input(self) -> (GlyphStyle, Button) {
        self.glyphs.on_pad(self.part)
    }
    /// The part this glyph is for (what the pad reads, after any letters), for `pad status`.
    pub fn part(self) -> Button {
        self.part
    }
    /// What is printed on the button that plays the part: in letter mode, that button's letter.
    pub fn label(self) -> &'static str {
        let (family, button) = self.glyphs.on_pad(self.part);
        printed(button, family)
    }
    /// [`Self::label`] as a player reads it: the buttons printed with a word (View, Menu, Create,
    /// Options) in the player's language. `label` stays the English one for `pad status`.
    pub fn text(self) -> std::borrow::Cow<'static, str> {
        let label = self.label();
        match printed_word_key(label) {
            Some(key) => crate::lang::get_or(key, label).into(),
            None => label.into(),
        }
    }
    /// The colour (RGB) of the button that plays the part.
    pub fn color(self) -> [u8; 3] {
        let (family, button) = self.glyphs.on_pad(self.part);
        colour(button, family)
    }
}

/// What is printed on a button of a pad family (`Auto` reads as Xbox).
fn printed(button: Button, style: GlyphStyle) -> &'static str {
    let i = button as usize;
    match style {
        GlyphStyle::PlayStation => [
            "×", "○", "□", "△", "L1", "R1", "L2", "R2", "Create", "Options", "L3", "R3", "↑", "↓",
            "←", "→", "L4", "L5", "R4", "R5", "C", "GL", "GR",
        ][i],
        GlyphStyle::Nintendo => [
            "B", "A", "Y", "X", "L", "R", "ZL", "ZR", "−", "+", "LS", "RS", "↑", "↓", "←", "→",
            "L4", "L5", "R4", "R5", "C", "GL", "GR",
        ][i],
        GlyphStyle::Steam => [
            "A", "B", "X", "Y", "L1", "R1", "L2", "R2", "View", "Menu", "L3", "R3", "↑", "↓", "←",
            "→", "L4", "L5", "R4", "R5", "C", "GL", "GR",
        ][i],
        GlyphStyle::Xbox | GlyphStyle::Auto => [
            "A", "B", "X", "Y", "LB", "RB", "LT", "RT", "View", "Menu", "LS", "RS", "↑", "↓", "←",
            "→", "L4", "L5", "R4", "R5", "C", "GL", "GR",
        ][i],
    }
}
/// The translation key of a button printed with a word, not a letter or a symbol.
fn printed_word_key(label: &str) -> Option<&'static str> {
    Some(match label {
        "View" => "horizon.pad.button.view",
        "Menu" => "horizon.pad.button.menu",
        "Create" => "horizon.pad.button.create",
        "Options" => "horizon.pad.button.options",
        _ => return None,
    })
}
/// The glyph's colour (RGB): face buttons in their family's colours,
/// the rest white.
fn colour(button: Button, style: GlyphStyle) -> [u8; 3] {
    let face = match button {
        Button::South => 0,
        Button::East => 1,
        Button::West => 2,
        Button::North => 3,
        _ => return [255, 255, 255],
    };
    match style {
        GlyphStyle::PlayStation => [
            [124, 178, 232],
            [235, 110, 110],
            [222, 145, 205],
            [92, 205, 170],
        ][face],
        GlyphStyle::Nintendo => [255, 255, 255],
        GlyphStyle::Xbox | GlyphStyle::Auto | GlyphStyle::Steam => [
            [110, 200, 90],
            [235, 90, 80],
            [80, 150, 240],
            [240, 200, 60],
        ][face],
    }
}

/// The picture of a button in a family.
fn find(button: Button, style: GlyphStyle) -> Option<&'static Art> {
    let family = match style {
        GlyphStyle::Auto => GlyphStyle::Xbox,
        family => family,
    };
    ART.iter()
        .find(|art| art.family == family && art.button == button)
}

/// The sprite of a button in a family, if it has one: the tests name the files by it.
#[cfg(test)]
fn sprite(button: Button, style: GlyphStyle) -> Option<&'static str> {
    find(button, style).map(|art| art.sprite)
}

/// The sprite this atlas can draw for the glyph; none (the boot screen's atlas) means text.
pub fn art(atlas: &HudAtlas, glyph: Glyph) -> Option<&'static str> {
    let (family, button) = glyph.glyphs.on_pad(glyph.part);
    provider()?
        .sprite(family, button)
        .filter(|name| atlas.sprites.contains_key(*name))
}

/// How wide the art shows: half its texture (IHDR's width, in a PNG's first bytes) less its edge.
/// A pack's own texture of another size is drawn in the same place.
fn art_width(art: &Art) -> f32 {
    let texels = u32::from_be_bytes([art.png[16], art.png[17], art.png[18], art.png[19]]);
    texels as f32 / 2.0 - 2.0 * MARGIN
}

/// How wide the glyph shows, in GUI pixels.
pub fn width(atlas: &HudAtlas, glyph: Glyph) -> f32 {
    let (family, button) = glyph.glyphs.on_pad(glyph.part);
    match art(atlas, glyph).and_then(|_| provider()?.width(family, button)) {
        Some(width) => width,
        None => key_label_width(atlas, &glyph.text()),
    }
}

/// What the glyph covers with its label's text at `(x, y)`: `[x, y, w, h]` in GUI pixels.
pub fn rect(atlas: &HudAtlas, glyph: Glyph, x: f32, y: f32) -> [f32; 4] {
    [x - 1.0, y - 2.0, width(atlas, glyph), HEIGHT]
}

/// Draw the glyph over the 8 pixel text line at `(x, y)`, filling [`rect`]. A dark key backs text
/// only: the art brings its own.
pub fn draw(batch: &mut HudBatch, atlas: &HudAtlas, glyph: Glyph, x: f32, y: f32) {
    let [left, top, wide, tall] = rect(atlas, glyph, x, y);
    draw_tinted(batch, atlas, glyph, [left, top, wide, tall], u32::MAX);
}

/// Draw a control glyph with a colour multiplier (packed as [`rgba`]), in its layout box.
pub fn draw_tinted(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    glyph: Glyph,
    rect: [f32; 4],
    tint: u32,
) {
    let [left, top, wide, tall] = rect;
    if let Some(name) = art(atlas, glyph) {
        let (x, y) = (left - MARGIN, top - MARGIN);
        let (w, h) = (wide + 2.0 * MARGIN, tall + 2.0 * MARGIN);
        // The art's texture is twice the size it shows: sampling it nearest is exact at GUI
        // scale 2, but halved at 1 it drops the thin strokes of a pack's art, so the copy
        // the atlas filtered to this size draws the glyph where there is one.
        let small = atlas.sprites.get(name).copied().and_then(|full| {
            let (_, texels) = full.texels((atlas.width, atlas.height));
            if h * batch.scale <= DRAWN_HEIGHT && h * batch.scale < texels as f32 {
                atlas.at_scale_one.get(name).copied()
            } else {
                None
            }
        });
        match small {
            Some(small) => batch.rect_uv(x, y, w, h, small, tint),
            None => batch.sprite_scaled(atlas, name, x, y, w, h, tint),
        }
    } else {
        draw_key_label(batch, atlas, &glyph.text(), rect, glyph.color(), tint);
    }
}

/// The width of a stock text key, including its padding.
pub fn key_label_width(atlas: &HudAtlas, label: &str) -> f32 {
    HudBatch::text_width(atlas, label).ceil() + 4.0
}

/// Draw a stock text key: the same dark cap and baseline used for controller text glyphs.
pub fn draw_key_label(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    label: &str,
    [left, top, wide, tall]: [f32; 4],
    rgb: [u8; 3],
    tint: u32,
) {
    let [r, g, b, a] = tint.to_le_bytes();
    let mul = |base: u8, channel: u8| ((u16::from(base) * u16::from(channel) + 127) / 255) as u8;
    batch.fill(
        atlas,
        left,
        top,
        wide,
        tall,
        rgba(mul(40, r), mul(40, g), mul(40, b), a),
    );
    batch.text(
        atlas,
        label,
        left + 2.0,
        top + 2.0,
        rgba(mul(rgb[0], r), mul(rgb[1], g), mul(rgb[2], b), a),
        false,
    );
}

/// Horizon's art for the atlas: each `(sprite, width, height, RGBA texels)`.
pub fn images() -> impl Iterator<Item = (String, u32, u32, Vec<u8>)> {
    let (name, png) = (pad_cursor::SPRITE, pad_cursor::PNG);
    let (w, h, pixels) = decode(png).expect("Horizon's controller art is PNG");
    provider()
        .map(|provider| provider.images())
        .unwrap_or_default()
        .into_iter()
        .chain([(name.to_owned(), w, h, pixels)])
}

fn decode(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let (w, h) = (reader.info().width, reader.info().height);
    let mut buf = vec![0; reader.output_buffer_size()?];
    let frame = reader.next_frame(&mut buf).ok()?;
    let channels = frame.color_type.samples();
    let pixels = buf
        .chunks(channels)
        .take((w * h) as usize)
        .flat_map(|p| match channels {
            4 => [p[0], p[1], p[2], p[3]],
            3 => [p[0], p[1], p[2], 255],
            2 => [p[0], p[0], p[0], p[1]],
            _ => [p[0], p[0], p[0], 255],
        })
        .collect();
    Some((w, h, pixels))
}

#[cfg(test)]
mod tests {
    #[test]
    fn filtered_art_skips_animation_and_never_uses_an_existing_name() {
        let image = |name: &str| (name.to_owned(), 32, 32, vec![255; 32 * 32 * 4]);
        let name = "horizon:gui/controller/example";
        let animated = "horizon:gui/controller/animated";
        let existing = format!("{name}@1x");
        let cursor = crate::pad_cursor::SPRITE;
        let images = vec![
            image(name),
            image(&existing),
            image(animated),
            image(cursor),
        ];
        let (_, names) = super::scale_one_images(&images, &[animated.to_owned()]);
        assert!(!names.contains_key(&existing));
        assert!(
            names
                .iter()
                .any(|(copy, base)| copy != &existing && base == name)
        );
        assert!(!names.values().any(|base| base == animated));
        assert!(!names.values().any(|base| base == cursor));
    }

    #[test]
    fn the_cursor_is_a_crosshair_centred_on_its_point() {
        let (_, w, h, px) = super::images()
            .find(|i| i.0 == crate::pad_cursor::SPRITE)
            .expect("the cursor is packed");
        assert_eq!(
            (w as f32, h as f32),
            (
                crate::pad_cursor::DRAWN * 2.0,
                crate::pad_cursor::DRAWN * 2.0
            )
        );
        let alpha = |x: u32, y: u32| px[((y * w + x) * 4 + 3) as usize];
        let middle = (w / 2 - 1)..=(w / 2);
        assert!(
            middle
                .clone()
                .any(|x| middle.clone().any(|y| alpha(x, y) > 0)),
            "the clicked point sits on the crosshair"
        );
        assert_eq!(alpha(0, 0), 0, "corners are clear: a plus, not a square");
        assert_eq!(crate::pad_cursor::origin((100.0, 50.0)), (92.0, 42.0));
    }
    use super::*;

    fn atlas() -> HudAtlas {
        HudAtlas::build(&crate::resource_source::ResourceSource::indexed(
            Default::default(),
        ))
        .unwrap()
    }

    /// Settings as `horizon-controller.txt` has them, with Nintendo Buttons set as `letters` says.
    fn settings(letters: bool) -> PadSettings {
        PadSettings::parse(&format!("glyphs:auto\nnintendoLetters:{letters}\n"))
    }

    /// A glyph for any part on a pad of `family` going by places: the tests reach the table
    /// directly.
    fn g(part: Button, family: GlyphStyle) -> Glyph {
        Glyph {
            part,
            glyphs: Glyphs::of(&settings(false), family),
        }
    }

    fn file(button: Button, style: GlyphStyle) -> Option<&'static str> {
        sprite(button, style).and_then(|name| name.strip_prefix("horizon:gui/controller/"))
    }

    /// The batch's quads as `[left, top, right, bottom]`.
    fn quads(batch: &HudBatch) -> Vec<[f32; 4]> {
        batch
            .vertices
            .as_chunks::<6>()
            .0
            .iter()
            .map(|quad| {
                let xs = quad.iter().map(|v| v.pos[0]);
                let ys = quad.iter().map(|v| v.pos[1]);
                [
                    xs.clone().fold(f32::MAX, f32::min),
                    ys.clone().fold(f32::MAX, f32::min),
                    xs.fold(f32::MIN, f32::max),
                    ys.fold(f32::MIN, f32::max),
                ]
            })
            .collect()
    }

    #[test]
    fn xbox_and_auto_show_the_letters_and_shoulders() {
        for style in [GlyphStyle::Xbox, GlyphStyle::Auto] {
            for (button, expected) in [
                (Button::South, "xb_a"),
                (Button::East, "xb_b"),
                (Button::West, "xb_x"),
                (Button::North, "xb_y"),
                (Button::LeftBumper, "xb_lb"),
                (Button::RightBumper, "xb_rb"),
                (Button::LeftTrigger, "xb_lt"),
                (Button::RightTrigger, "xb_rt"),
                (Button::Select, "xb_view"),
                (Button::Start, "xb_menu"),
            ] {
                assert_eq!(file(button, style), Some(expected));
            }
        }
    }

    #[test]
    fn playstation_shows_its_symbols_by_position_and_its_own_shoulders() {
        let style = GlyphStyle::PlayStation;
        assert_eq!(file(Button::South, style), Some("psx_cross"));
        assert_eq!(file(Button::East, style), Some("psx_circle"));
        assert_eq!(file(Button::West, style), Some("psx_square"));
        assert_eq!(file(Button::North, style), Some("psx_triangle"));
        assert_eq!(file(Button::LeftBumper, style), Some("psx_l1"));
        assert_eq!(file(Button::RightTrigger, style), Some("psx_r2"));
        assert_eq!(file(Button::Select, style), Some("psx_create"));
    }

    #[test]
    fn nintendo_shows_what_its_pad_prints_at_each_position() {
        let style = GlyphStyle::Nintendo;
        assert_eq!(file(Button::South, style), Some("nx_b"));
        assert_eq!(file(Button::East, style), Some("nx_a"));
        assert_eq!(file(Button::West, style), Some("nx_y"));
        assert_eq!(file(Button::North, style), Some("nx_x"));
        assert_eq!(file(Button::LeftBumper, style), Some("nx_l"));
        assert_eq!(file(Button::RightTrigger, style), Some("nx_zr"));
        assert_eq!(file(Button::Select, style), Some("nx_minus"));
        assert_eq!(file(Button::Start, style), Some("nx_plus"));
    }

    #[test]
    fn every_family_has_its_own_file_for_every_button() {
        // These are the positional buttons shared by all four families. Keep
        // this list explicit: Button::ALL also contains family-specific
        // buttons, so slicing it by enum order silently drops coverage when a
        // new button is inserted.
        const COMMON_BUTTONS: [Button; 16] = [
            Button::South,
            Button::East,
            Button::West,
            Button::North,
            Button::LeftBumper,
            Button::RightBumper,
            Button::LeftTrigger,
            Button::RightTrigger,
            Button::Select,
            Button::Start,
            Button::LeftStick,
            Button::RightStick,
            Button::DPadUp,
            Button::DPadDown,
            Button::DPadLeft,
            Button::DPadRight,
        ];
        for (style, prefix) in [
            (GlyphStyle::Xbox, "xb_"),
            (GlyphStyle::PlayStation, "psx_"),
            (GlyphStyle::Nintendo, "nx_"),
            (GlyphStyle::Steam, "st_"),
        ] {
            for button in COMMON_BUTTONS {
                let name = file(button, style).unwrap_or_else(|| panic!("{button:?}"));
                assert!(name.starts_with(prefix), "{name}");
            }
        }
    }

    #[test]
    fn family_specific_buttons_keep_their_print_when_art_is_unavailable() {
        let atlas = atlas();
        for (button, family, label) in [
            (Button::C, GlyphStyle::Nintendo, "C"),
            (Button::GL, GlyphStyle::Nintendo, "GL"),
            (Button::GR, GlyphStyle::Nintendo, "GR"),
            (Button::L4, GlyphStyle::Steam, "L4"),
            (Button::L5, GlyphStyle::Steam, "L5"),
            (Button::R4, GlyphStyle::Steam, "R4"),
            (Button::R5, GlyphStyle::Steam, "R5"),
        ] {
            assert!(file(button, family).is_some());
            for style in [
                GlyphStyle::Xbox,
                GlyphStyle::PlayStation,
                GlyphStyle::Nintendo,
                GlyphStyle::Steam,
            ] {
                if style != family {
                    let glyph = Glyph::physical(button, style);
                    assert_eq!(art(&atlas, glyph), None);
                    assert_eq!(glyph.text(), label);
                    assert_eq!(width(&atlas, glyph), key_label_width(&atlas, label));
                }
            }
        }
    }

    /// Each family's art is its own drawing: Nintendo's once was Xbox's files copied (LB for L, a red
    /// B), and View, Create and − were one plain minus.
    #[test]
    fn no_two_buttons_share_a_picture_across_families() {
        let differs = |a: &Art, b: &Art| a.button == b.button && a.family != b.family;
        // The sticks and the d-pad are the same part on every pad, so they may share a picture.
        let shared = [
            Button::LeftStick,
            Button::RightStick,
            Button::DPadUp,
            Button::DPadDown,
            Button::DPadLeft,
            Button::DPadRight,
        ];
        for (i, art) in ART.iter().enumerate() {
            for other in ART[..i].iter().filter(|o| o.png == art.png) {
                assert!(
                    differs(art, other) && shared.contains(&art.button),
                    "{} is {}",
                    art.sprite,
                    other.sprite
                );
            }
        }
    }

    #[test]
    fn every_sprite_has_its_texture_at_twice_gui_size() {
        let images: Vec<_> = images().collect();
        assert_eq!(images.len(), ART.len() + 1, "the art and the cursor");
        for (name, w, h, pixels) in &images {
            assert_eq!(pixels.len(), (w * h * 4) as usize, "{name}");
            assert_eq!(*h as f32, DRAWN_HEIGHT * 2.0, "{name}");
        }
        for art in ART {
            let (_, w, ..) = images.iter().find(|i| i.0 == art.sprite).unwrap();
            assert_eq!(art_width(art), *w as f32 / 2.0 - 4.0, "{}", art.sprite);
        }
    }

    #[test]
    fn no_button_has_two_pictures_in_a_family() {
        for (i, art) in ART.iter().enumerate() {
            assert!(
                !ART[..i]
                    .iter()
                    .any(|a| a.family == art.family && a.button == art.button),
                "{}",
                art.sprite
            );
        }
    }

    #[test]
    fn art_measures_from_its_shape_and_text_from_its_label() {
        let atlas = atlas();
        assert_eq!(width(&atlas, g(Button::South, GlyphStyle::Xbox)), 12.0);
        assert_eq!(width(&atlas, g(Button::LeftBumper, GlyphStyle::Xbox)), 20.0);
        assert_eq!(
            width(&atlas, g(Button::LeftBumper, GlyphStyle::PlayStation)),
            20.0
        );
        assert_eq!(width(&atlas, g(Button::DPadUp, GlyphStyle::Nintendo)), 12.0);
        assert_eq!(
            width(&atlas, g(Button::LeftTrigger, GlyphStyle::Nintendo)),
            20.0
        );
        let mut no_art = atlas;
        no_art
            .sprites
            .remove(sprite(Button::LeftTrigger, GlyphStyle::Nintendo).unwrap());
        let label = HudBatch::text_width(&no_art, "ZL").ceil() + 4.0;
        assert_eq!(
            width(&no_art, g(Button::LeftTrigger, GlyphStyle::Nintendo)),
            label
        );
    }

    #[test]
    fn an_atlas_without_the_art_falls_back_to_text() {
        let mut atlas = atlas();
        atlas
            .sprites
            .remove(sprite(Button::South, GlyphStyle::Xbox).unwrap());
        assert_eq!(art(&atlas, g(Button::South, GlyphStyle::Xbox)), None);
        let label = HudBatch::text_width(&atlas, "A").ceil() + 4.0;
        assert_eq!(width(&atlas, g(Button::South, GlyphStyle::Xbox)), label);
    }

    #[test]
    fn art_is_one_quad_centred_on_the_text_line_with_no_key_behind_it() {
        let atlas = atlas();
        let mut batch = HudBatch::scratch([640, 480]);
        draw(
            &mut batch,
            &atlas,
            g(Button::South, GlyphStyle::Xbox),
            10.0,
            20.0,
        );
        assert_eq!(quads(&batch), vec![[7.0, 16.0, 23.0, 32.0]]);
        let mut batch = HudBatch::scratch([640, 480]);
        draw(
            &mut batch,
            &atlas,
            g(Button::LeftBumper, GlyphStyle::Xbox),
            10.0,
            20.0,
        );
        assert_eq!(quads(&batch), vec![[7.0, 16.0, 31.0, 32.0]]);
    }

    /// The art's texture is twice the size it shows: at GUI scale 2 that is texel for texel,
    /// and at scale 1 the atlas's filtered copy keeps the pack art's thin strokes.
    #[test]
    fn the_glyph_drawn_below_its_texture_size_uses_the_filtered_copy() {
        use crate::hud::{GuiScale, Rect};

        let mut atlas = atlas();
        let name = sprite(Button::South, GlyphStyle::Xbox).unwrap();
        let full = atlas.sprites[name];
        let small = Rect {
            u0: 0.0,
            v0: 0.0,
            u1: 0.25,
            v1: 0.25,
            w: 16,
            h: 16,
        };
        atlas.at_scale_one.insert(name.to_owned(), small);
        let mut one = HudBatch::new(
            [320, 240],
            GuiScale {
                requested: 1,
                unicode: false,
            },
        );
        assert_eq!(one.scale, 1.0);
        draw(
            &mut one,
            &atlas,
            g(Button::South, GlyphStyle::Xbox),
            10.0,
            20.0,
        );
        assert_eq!(one.vertices[0].uv, [small.u0, small.v0]);
        assert_eq!(one.vertices[2].uv, [small.u1, small.v1]);
        // At scale 2 the quad shows all 32 texels: the art itself, unfiltered.
        let mut two = HudBatch::scratch([640, 480]);
        assert_eq!(two.scale, 2.0);
        draw(
            &mut two,
            &atlas,
            g(Button::South, GlyphStyle::Xbox),
            10.0,
            20.0,
        );
        assert_eq!(two.vertices[0].uv, [full.u0, full.v0]);
        assert_eq!(two.vertices[2].uv, [full.u1, full.v1]);
        // A 64-texel resource-pack replacement must not enlarge the 16-texel copy at scale 2.
        let large = Rect {
            u0: 0.5,
            v0: 0.5,
            u1: 0.5 + 64.0 / atlas.width as f32,
            v1: 0.5 + 64.0 / atlas.height as f32,
            w: 64,
            h: 64,
        };
        atlas.sprites.insert(name.to_owned(), large);
        let mut two_large = HudBatch::scratch([640, 480]);
        draw(
            &mut two_large,
            &atlas,
            g(Button::South, GlyphStyle::Xbox),
            10.0,
            20.0,
        );
        assert_eq!(two_large.vertices[0].uv, [large.u0, large.v0]);
    }

    #[test]
    fn text_sits_on_a_key_covering_what_rect_says() {
        let mut atlas = atlas();
        let style = GlyphStyle::Nintendo;
        atlas.sprites.remove(sprite(Button::South, style).unwrap());
        let mut batch = HudBatch::scratch([640, 480]);
        draw(&mut batch, &atlas, g(Button::South, style), 10.0, 20.0);
        let [x, y, w, h] = rect(&atlas, g(Button::South, style), 10.0, 20.0);
        assert_eq!(quads(&batch)[0], [x, y, x + w, y + h]);
    }

    /// The part a pad going by its letters reads when `button` is pressed (`PadState::by_letter`,
    /// as `Pads` reads the pad), so the expectation doesn't come from the glyph code.
    fn part_read_from(button: Button) -> Button {
        let mut pad = crate::gamepad::PadState::default();
        pad.set(button, true);
        let read = pad.by_letter();
        Button::ALL.into_iter().find(|b| read.held(*b)).unwrap()
    }

    #[test]
    fn letter_mode_shows_the_button_that_plays_each_part() {
        let atlas = atlas();
        let letters = Glyphs::of(&settings(true), GlyphStyle::Nintendo);
        for button in Button::ALL {
            let shown = Glyph {
                part: part_read_from(button),
                glyphs: letters,
            };
            let printed = g(button, GlyphStyle::Nintendo);
            assert_eq!(shown.label(), printed.label(), "{button:?}");
            assert_eq!(art(&atlas, shown), art(&atlas, printed), "{button:?}");
        }
        // As a Switch: the A on the right confirms and jumps, B goes back, X and Y swap.
        let label = |job| Glyph::menu(job, letters).label();
        assert_eq!(label(MenuJob::Confirm), "A");
        assert_eq!(label(MenuJob::Back), "B");
        assert_eq!(label(MenuJob::Alternate), "X");
        assert_eq!(label(MenuJob::Extra), "Y");
        let confirm = art(&atlas, Glyph::menu(MenuJob::Confirm, letters));
        assert_eq!(confirm, Some("horizon:gui/controller/nx_a"));
    }

    #[test]
    fn only_a_nintendo_pad_with_nintendo_glyphs_goes_by_letters() {
        let label = |settings: &PadSettings, family| {
            Glyph::menu(MenuJob::Confirm, Glyphs::of(settings, family)).label()
        };
        // By places, a Nintendo pad's confirm is the B at the bottom.
        assert_eq!(label(&settings(false), GlyphStyle::Nintendo), "B");
        // An Xbox pad has no letters to swap.
        assert_eq!(label(&settings(true), GlyphStyle::Xbox), "A");
        // A player who chose Xbox glyphs sees them, though the Nintendo pad is read by letters.
        let chosen = PadSettings::parse("glyphs:xbox\nnintendoLetters:true\n");
        assert_eq!(label(&chosen, GlyphStyle::Nintendo), "A");
        // A controller nobody holds yet is asked by places.
        let unheld = Glyphs::unheld(&settings(true), GlyphStyle::Nintendo);
        assert_eq!(Glyph::menu(MenuJob::Confirm, unheld).label(), "B");
    }

    #[test]
    fn position_mode_names_each_part_by_its_place() {
        assert_eq!(g(Button::South, GlyphStyle::Nintendo).label(), "B");
        assert_eq!(g(Button::South, GlyphStyle::Xbox).label(), "A");
        assert_eq!(g(Button::South, GlyphStyle::PlayStation).label(), "×");
        assert_eq!(
            g(Button::RightTrigger, GlyphStyle::PlayStation).label(),
            "R2"
        );
        assert_eq!(g(Button::DPadLeft, GlyphStyle::Xbox).label(), "←");
    }

    /// A provider of its own: jump is always North, confirm is always East, no pictures.
    struct Own;

    impl GlyphProvider for Own {
        fn part(&self, of: GlyphOf, settings: &PadSettings) -> Option<Button> {
            match of {
                GlyphOf::Bound("key.jump") => Some(Button::North),
                of => of.button(settings),
            }
        }
        fn menu_part(&self, job: MenuJob) -> Button {
            match job {
                MenuJob::Confirm => Button::East,
                job => job.button(),
            }
        }
        fn sprite(&self, _family: GlyphStyle, _button: Button) -> Option<&'static str> {
            None
        }
        fn width(&self, _family: GlyphStyle, _button: Button) -> Option<f32> {
            None
        }
        fn images(&self) -> Vec<(String, u32, u32, Vec<u8>)> {
            Vec::new()
        }
    }

    #[test]
    fn the_provider_answers_which_glyph_shows_an_action() {
        let settings = settings(false);
        let jump = GlyphOf::Bound("key.jump");
        // The registered provider's answer wins over the player's binding.
        assert_eq!(part_of(Some(&Own), jump, &settings), Some(Button::North));
        assert_eq!(Own.menu_part(MenuJob::Confirm), Button::East);
        // Horizon's provider, and none at all, answer with the binding and the job's part.
        let bound = settings.binding("key.jump");
        assert_eq!(part_of(Some(&HorizonGlyphs), jump, &settings), bound);
        assert_eq!(part_of(None, jump, &settings), bound);
        assert_eq!(HorizonGlyphs.menu_part(MenuJob::Confirm), Button::South);
        assert_eq!(HorizonGlyphs.face_width(), FACE_WIDTH);
        // An unbound action has no glyph, provider or not.
        let mut unbound = settings.clone();
        unbound.bind("key.jump", None);
        assert_eq!(part_of(Some(&HorizonGlyphs), jump, &unbound), None);
        assert_eq!(part_of(None, jump, &unbound), None);
    }

    /// A provider that overrides only the menu part: confirm is East, the rest default.
    struct MenuOwn;

    impl GlyphProvider for MenuOwn {
        fn menu_part(&self, job: MenuJob) -> Button {
            match job {
                MenuJob::Confirm => Button::East,
                job => job.button(),
            }
        }
        fn sprite(&self, _family: GlyphStyle, _button: Button) -> Option<&'static str> {
            None
        }
        fn width(&self, _family: GlyphStyle, _button: Button) -> Option<f32> {
            None
        }
        fn images(&self) -> Vec<(String, u32, u32, Vec<u8>)> {
            Vec::new()
        }
    }

    #[test]
    fn a_menu_override_shows_the_same_glyph_through_of_and_menu() {
        let settings = settings(false);
        let xbox = Glyphs::of(&settings, GlyphStyle::Xbox);
        let through_of = Glyph::of_from(
            Some(&MenuOwn),
            GlyphOf::Menu(MenuJob::Confirm),
            &settings,
            xbox,
        )
        .unwrap();
        let through_menu = Glyph::menu_from(Some(&MenuOwn), MenuJob::Confirm, xbox);
        assert_eq!(through_of, through_menu);
        assert_eq!(through_of.part(), Button::East);
        // Bound actions still answer from the player's binding.
        assert_eq!(
            part_of(Some(&MenuOwn), GlyphOf::Bound("key.jump"), &settings),
            settings.binding("key.jump")
        );
    }

    #[test]
    fn rebinding_an_action_changes_its_glyph() {
        let mut settings = settings(false);
        let xbox = Glyphs::of(&settings, GlyphStyle::Xbox);
        let jump = GlyphOf::Bound("key.jump");
        let before = Glyph::of(jump, &settings, xbox).unwrap();
        settings.bind("key.jump", Some(Button::North));
        let after = Glyph::of(jump, &settings, xbox).unwrap();
        assert_ne!(before.label(), after.label());
        assert_eq!(after.label(), "Y");
        settings.bind("key.jump", None);
        assert_eq!(Glyph::of(jump, &settings, xbox), None);
    }
}
