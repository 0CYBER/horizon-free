use super::*;
use crate::horizon_shaders::{Lang, Macros, PackOption, Properties, Screens};
use crate::hud::HudBatch;
use crate::settings_shell::{Hosted, Part, Screen as _, Shell, Target};
use crate::shader_options::ShaderOptions;
use crate::shader_pack_list::Entry;
use winit::keyboard::KeyCode as K;

const SIZE: (f32, f32) = (854.0, 480.0);
const CLICK: Output = Output::Event(Event::ButtonClick);
const CHANGED: Output = Output::Event(Event::Changed);

use crate::hud::test_atlas as atlas;

fn entry(file: &str, kind: Kind) -> Entry {
    Entry {
        file: file.into(),
        key: file.into(),
        title: file.into(),
        kind,
        options: Vec::new(),
        values: Vec::new(),
        pages: Vec::new(),
        traces: false,
    }
}

fn option(name: &str, values: &[&str], switch: bool) -> (String, PackOption) {
    let o = PackOption {
        name: name.into(),
        default: values[0].into(),
        values: values.iter().map(|v| (*v).into()).collect(),
        switch,
        tested: true,
    };
    (name.to_owned(), o)
}

/// `A.zip` picked, with `options` laid out by `properties`.
fn classic_pack(options: BTreeMap<String, PackOption>, properties: &str) -> Settings {
    let mut s = Settings {
        shader_packs: vec![entry("A.zip", Kind::Classic), entry("B.zip", Kind::Classic)],
        ..Settings::default()
    };
    s.horizon.shader_pack = "A.zip".into();
    let screens = Screens::parse(
        &Properties::parse(properties, &Macros::standard()),
        &options,
    );
    s.shader_options = Some(ShaderOptions::new(
        "A.zip".into(),
        options,
        screens,
        Lang::default(),
        BTreeMap::new(),
    ));
    s
}

/// Two packs, the first picked: a `shaders/` pack with a main screen, a Lighting screen and
/// a Shadows screen inside it. Options by name: BLOOM 0, QUALITY 1, SHADOW_RES 2, SUN 3.
fn settings() -> Settings {
    let options = BTreeMap::from([
        option("BLOOM", &["false", "true"], true),
        option("QUALITY", &["1", "2", "3"], false),
        option("SHADOW_RES", &["1024", "2048", "4096"], false),
        option("SUN", &["1", "2"], false),
    ]);
    classic_pack(
        options,
        "screen = <profile> [LIGHTING] BLOOM QUALITY\nscreen.LIGHTING = SUN [SHADOWS]\n\
             screen.SHADOWS = SHADOW_RES\nsliders = SHADOW_RES\n\
             profile.LOW = SHADOW_RES=1024\nprofile.HIGH = SHADOW_RES=4096\n",
    )
}

/// The picked pack with `n` screens, each linked from its main one: more than the page list
/// of a short window holds.
fn many_screens(n: usize) -> Settings {
    let names: Vec<String> = (0..n).map(|i| format!("S{i}")).collect();
    let options = names
        .iter()
        .map(|name| option(&format!("O_{name}"), &["false", "true"], true))
        .collect();
    let links: Vec<String> = names.iter().map(|n| format!("[{n}]")).collect();
    let mut text = format!("screen = {}\n", links.join(" "));
    for name in &names {
        text += &format!("screen.{name} = O_{name}\n");
    }
    classic_pack(options, &text)
}

fn shell_at(tab: Tab) -> Shell<ShaderScreen> {
    let mut shell = Shell::<ShaderScreen>::default();
    shell.show(tab);
    shell
}

fn press(shell: &mut Shell<ShaderScreen>, s: &mut Settings, item: Item) -> Vec<Output> {
    let at = shell.point_at(s, SIZE, item);
    shell.click(s, at, SIZE, false, false, false)
}

#[test]
fn refused_native_pick_is_off_until_recovery_and_can_still_be_cleared() {
    let mut s = Settings {
        shader_packs: vec![
            entry("broken", Kind::Horizon),
            entry("other", Kind::Classic),
        ],
        ..Settings::default()
    };
    s.horizon.shader_pack = "broken".into();
    let mut screen = ShaderScreen::default();
    let before = screen.stamp(&s);
    assert_eq!(
        screen.sheets(&s)[0].groups[0].rows[0].value,
        Value::Switch(true)
    );
    screen.refused = Some(("broken".into(), "broken".into()));
    assert_ne!(screen.stamp(&s), before);
    let sheets = screen.sheets(&s);
    let row = &sheets[0].groups[0].rows[0];
    assert_eq!(row.value, Value::Switch(false));
    assert!(row.about.contains("refused"));
    assert_eq!(s.horizon.shader_pack, "broken");
    screen.refused = None;
    assert_eq!(screen.stamp(&s), before);
    assert_eq!(
        screen.sheets(&s)[0].groups[0].rows[0].value,
        Value::Switch(true)
    );
    // The saved id survives a refresh that can now only list the file.
    s.horizon.shader_pack = "horizon:probe".into();
    s.shader_packs[0].file = "broken".into();
    screen.refused = Some(("horizon:probe".into(), "broken".into()));
    let sheets = screen.sheets(&s);
    assert!(sheets[0].groups[0].rows[0].about.contains("refused"));
    assert!(!sheets[0].groups[0].rows[1].about.contains("refused"));
    screen.press(&mut s, Item::Pack(0), false);
    assert!(s.horizon.shader_pack.is_empty());
    screen.press(&mut s, Item::Pack(1), false);
    assert_eq!(
        screen.sheets(&s)[0].groups[0].rows[1].value,
        Value::Switch(true)
    );
}

#[test]
fn a_packs_screens_are_pages_its_main_one_first_under_the_packs_name() {
    let s = settings();
    let sheets = ShaderScreen::default().sheets(&s);
    let pages: Vec<(Tab, &str, bool)> = (sheets.iter())
        .map(|p| (p.id, p.name.as_str(), p.listed))
        .collect();
    // The page list holds the main screen and the ones it links to; Shadows opens from
    // Lighting.
    assert_eq!(
        pages,
        [
            (Tab::Packs, "Shader packs", true),
            (Tab::Screen(0), "General", true),
            (Tab::Screen(1), "LIGHTING", true),
            (Tab::Screen(2), "SHADOWS", false),
        ]
    );
    assert_eq!(sheets[1].heading.as_deref(), Some("A settings"));
    assert!(
        sheets
            .iter()
            .filter(|p| p.id != Tab::Screen(0))
            .all(|p| p.heading.is_none())
    );
    let rows: Vec<Item> = sheets[1].groups[0].rows.iter().map(|r| r.id).collect();
    assert_eq!(
        rows,
        [
            Item::Profile,
            Item::Link(1),
            Item::Option(0),
            Item::Option(1),
            Item::Reset
        ]
    );
    // A tick box, a value between arrows, a slider in its pack's steps, and links as buttons.
    let value = |sheet: usize, item| {
        let rows = &sheets[sheet].groups[0].rows;
        rows.iter().find(|r| r.id == item).unwrap().value.clone()
    };
    assert_eq!(value(1, Item::Option(0)), Value::Switch(false));
    assert_eq!(value(1, Item::Option(1)), Value::Choice("1".into()));
    assert_eq!(value(1, Item::Link(1)), Value::Press);
    assert!(matches!(
        value(3, Item::Option(2)),
        Value::Slider { steps: Some(2), .. }
    ));
    // Another pack's options are not this one's: only the pack list.
    let mut other = s.clone();
    other.horizon.shader_pack = "B.zip".into();
    assert_eq!(ShaderScreen::default().sheets(&other).len(), 1);
}

#[test]
fn a_short_page_list_collapses_a_packs_screens_and_leaves_none_out() {
    let s = many_screens(12);
    let mut shell = shell_at(Tab::Screen(4));
    // 427x480 GUI px: tall enough for the pack list, the pack's line and its 13 screens.
    let mut batch = HudBatch::scratch([854, 960]);
    shell.draw_test_frame(
        &s,
        &mut batch,
        &atlas(),
        (0.0, 0.0),
        false,
        None,
        &mut |_, _| {},
    );
    assert_eq!(shell.page_places().len(), 1 + 13);
    let mut batch = HudBatch::scratch([854, 480]);
    shell.draw_test_frame(
        &s,
        &mut batch,
        &atlas(),
        (0.0, 0.0),
        false,
        None,
        &mut |_, _| {},
    );
    let parts: Vec<(Tab, Part)> = shell.page_places().iter().map(|p| (p.0, p.2)).collect();
    assert_eq!(
        parts,
        [
            (Tab::Packs, Part::Tab),
            (Tab::Screen(3), Part::Prev),
            (Tab::Screen(4), Part::Shown),
            (Tab::Screen(5), Part::Next)
        ]
    );
}

#[test]
fn picking_a_pack_and_picking_it_again_turns_shaders_off() {
    for (kind, key) in [(Kind::Classic, "B.zip"), (Kind::Horizon, "horizon:warm")] {
        let mut s = settings();
        s.shader_packs[1].kind = kind;
        s.shader_packs[1].key = key.into();
        let mut shell = shell_at(Tab::Packs);
        let picks = vec![
            CLICK,
            Output::Event(Event::ShaderPack),
            Output::Event(Event::OpenShaderOptions),
        ];
        assert_eq!(press(&mut shell, &mut s, Item::Pack(1)), picks);
        assert_eq!(s.horizon.shader_pack, key);
        assert_eq!(picked(&s), Some((1, kind)));
        assert_eq!(switch(Item::Pack(1), &s), Some(true));
        press(&mut shell, &mut s, Item::Pack(1));
        assert_eq!(s.horizon.shader_pack, "");
        assert_eq!(switch(Item::Pack(0), &s), Some(false));
    }
}

#[test]
fn options_wait_for_apply_and_links_go_in_and_escape_back_out() {
    let mut s = settings();
    let mut shell = shell_at(Tab::Screen(0));
    let is_pending = |shell: &mut Shell<ShaderScreen>, s: &Settings| {
        shell.foot_at(s, SIZE).iter().any(|f| f.0 == Target::Apply)
    };
    assert!(!is_pending(&mut shell, &s));
    assert_eq!(press(&mut shell, &mut s, Item::Option(0)), [CLICK, CHANGED]);
    assert_eq!(switch(Item::Option(0), &s), Some(true));
    assert!(is_pending(&mut shell, &s));
    // Stepped back, nothing waits.
    press(&mut shell, &mut s, Item::Option(0));
    assert!(!is_pending(&mut shell, &s));
    press(&mut shell, &mut s, Item::Option(0));
    // Apply saves them and reads the pack again.
    let apply = shell
        .foot_at(&s, SIZE)
        .into_iter()
        .find(|f| f.0 == Target::Apply);
    let [x, y, w, h] = apply.unwrap().1;
    let applied = shell.click(
        &mut s,
        (x + w / 2.0, y + h / 2.0),
        SIZE,
        false,
        false,
        false,
    );
    let reload = [Event::ShaderOptions, Event::OpenShaderOptions].map(Output::Event);
    assert_eq!(applied, [&[CLICK][..], &reload].concat());
    // Into Lighting, then Shadows, which isn't in the page list: Escape backs out of each.
    press(&mut shell, &mut s, Item::Link(1));
    press(&mut shell, &mut s, Item::Link(2));
    assert_eq!(shell.open_page(), Some(Tab::Screen(2)));
    let mut batch = HudBatch::scratch([1708, 960]);
    shell.draw_test_frame(
        &s,
        &mut batch,
        &atlas(),
        (0.0, 0.0),
        false,
        None,
        &mut |_, _| {},
    );
    assert_eq!(shell.lit_page(), Some(Tab::Screen(1)));
    assert!(shell.key(&mut s, K::Escape, None, false, SIZE).is_empty());
    assert_eq!(shell.open_page(), Some(Tab::Screen(1)));
    shell.key(&mut s, K::Escape, None, false, SIZE);
    let done = shell.key(&mut s, K::Escape, None, false, SIZE);
    assert_eq!(
        done,
        [Output::Done],
        "the main screen's Escape closes the screen"
    );
    // Reset puts the option back.
    press(&mut shell, &mut s, Item::Reset);
    assert_eq!(switch(Item::Option(0), &s), Some(false));
}

#[test]
fn left_and_right_step_an_option_and_a_shift_click_steps_it_back() {
    let mut s = settings();
    let mut shell = shell_at(Tab::Screen(0));
    let value = |s: &Settings| classic(s).unwrap().value("QUALITY").map(str::to_owned);
    shell.set_focus(Some(Target::Row(Item::Option(1))));
    shell.key(&mut s, K::ArrowRight, None, false, SIZE);
    assert_eq!(value(&s).as_deref(), Some("2"));
    shell.key(&mut s, K::ArrowLeft, None, false, SIZE);
    shell.key(&mut s, K::ArrowLeft, None, false, SIZE);
    assert_eq!(value(&s).as_deref(), Some("3"));
    let at = shell.point_at(&s, SIZE, Item::Option(1));
    shell.click(&mut s, at, SIZE, false, true, false);
    assert_eq!(
        value(&s).as_deref(),
        Some("3"),
        "the right button presses nothing"
    );
    shell.click(&mut s, at, SIZE, false, false, true);
    assert_eq!(value(&s).as_deref(), Some("2"));
    assert_eq!(shell.focused_row(), Some(Item::Option(1)));
}

#[test]
fn the_search_finds_an_option_on_a_screen_inside_another() {
    let s = settings();
    let mut shell = shell_at(Tab::Packs);
    shell.set_search("shadow_res");
    assert_eq!(shell.listed(&s, SIZE), [(Tab::Screen(2), Item::Option(2))]);
    assert_eq!(slider(Item::Option(2), &s), Some(0.0));
}

#[test]
fn tab_reaches_every_pack_the_folder_and_the_built_in_setting() {
    let mut s = settings();
    let mut shell = shell_at(Tab::Packs);
    let mut seen = Vec::new();
    for _ in 0..16 {
        shell.key(&mut s, K::Tab, None, false, SIZE);
        if let Some(item) = shell.focused_row()
            && !seen.contains(&item)
        {
            seen.push(item);
        }
    }
    let all = [
        Item::Pack(0),
        Item::Pack(1),
        Item::Folder,
        Item::ShadowCache,
        Item::RayTracing,
    ];
    assert_eq!(seen, all);
}

/// A Horizon pack picked, with a float option from 0 to 1 in steps of 0.1 at 0.5.
fn horizon_pack() -> Settings {
    let mut pack = entry("H", Kind::Horizon);
    pack.key = "horizon:slider_test".into();
    pack.options = vec![crate::horizon_shader_api::PackOption {
        id: "strength".into(),
        name: "Strength".into(),
        description: String::new(),
        kind: OptionKind::Float {
            default: 0.5,
            min: 0.0,
            max: 1.0,
            step: 0.1,
        },
    }];
    pack.values = vec![0.5];
    let mut s = Settings {
        shader_packs: vec![pack],
        ..Settings::default()
    };
    s.horizon.shader_pack = "horizon:slider_test".into();
    s
}

#[test]
fn a_horizon_packs_edits_batch_behind_apply_and_flush_on_leave() {
    let mut s = horizon_pack();
    let mut shell = shell_at(Tab::Screen(0));
    let is_pending = |shell: &mut Shell<ShaderScreen>, s: &Settings| {
        shell.foot_at(s, SIZE).iter().any(|f| f.0 == Target::Apply)
    };
    assert!(!is_pending(&mut shell, &s));
    let (_, y) = shell.point_at(&s, SIZE, Item::Option(0));
    let (track, width) = crate::settings_shell::Columns::of(SIZE.0, SIZE.1).track();
    let start = shell.click(&mut s, (track + 2.0, y), SIZE, false, false, false);
    assert_eq!(start, [Output::Event(Event::SliderDrag)]);
    shell.click(&mut s, (track + width, y), SIZE, true, false, false);
    assert_eq!(s.shader_packs[0].values[0], 1.0);
    // Drag release does not trigger an immediate save/rebuild: edits wait for Apply or leaving.
    assert_eq!(shell.release(), Some(Vec::new()));
    assert_eq!(shell.release(), None);
    assert!(is_pending(&mut shell, &s));
    // Left steps it one step without immediately saving either.
    let stepped = shell.key(&mut s, K::ArrowLeft, None, false, SIZE);
    assert_eq!(stepped, [Output::Event(Event::SliderDrag)]);
    assert!((s.shader_packs[0].values[0] - 0.9).abs() < 1e-6);
    assert!(is_pending(&mut shell, &s));
    // Clicking Apply saves once and clears pending.
    let apply = shell
        .foot_at(&s, SIZE)
        .into_iter()
        .find(|f| f.0 == Target::Apply)
        .unwrap();
    let [x, y, w, h] = apply.1;
    let applied = shell.click(
        &mut s,
        (x + w / 2.0, y + h / 2.0),
        SIZE,
        false,
        false,
        false,
    );
    assert_eq!(applied, [CLICK, Output::Event(Event::NativePackOptions(0))]);
    assert!(!is_pending(&mut shell, &s));
    // A further edit left unapplied flushes cleanly when leaving the screen.
    assert!(press(&mut shell, &mut s, Item::Option(0)).is_empty());
    let stepped = shell.key(&mut s, K::ArrowLeft, None, false, SIZE);
    assert_eq!(stepped, [Output::Event(Event::SliderDrag)]);
    assert!((s.shader_packs[0].values[0] - 0.8).abs() < 1e-6);
    assert!(is_pending(&mut shell, &s));
    assert_eq!(shell.screen.flush_native(&s), [Event::NativePackOptions(0)]);
    assert!(!is_pending(&mut shell, &s));
}

#[test]
fn undo_stays_available_when_edited_back_to_opening_value_after_apply() {
    let mut s = horizon_pack();
    let mut shell = shell_at(Tab::Screen(0));
    let has_foot = |shell: &mut Shell<ShaderScreen>, s: &Settings, target| {
        shell.foot_at(s, SIZE).iter().any(|f| f.0 == target)
    };
    // Open at 0.5, step to 0.6 and Apply (disk now holds 0.6).
    assert!(press(&mut shell, &mut s, Item::Option(0)).is_empty());
    let stepped = shell.key(&mut s, K::ArrowRight, None, false, SIZE);
    assert_eq!(stepped, [Output::Event(Event::SliderDrag)]);
    assert!((s.shader_packs[0].values[0] - 0.6).abs() < 1e-6);
    let apply = shell
        .foot_at(&s, SIZE)
        .into_iter()
        .find(|f| f.0 == Target::Apply)
        .unwrap();
    let [ax, ay, aw, ah] = apply.1;
    let applied = shell.click(
        &mut s,
        (ax + aw / 2.0, ay + ah / 2.0),
        SIZE,
        false,
        false,
        false,
    );
    assert_eq!(applied, [CLICK, Output::Event(Event::NativePackOptions(0))]);
    // Edit back to opening value 0.5 without applying: disk still differs from opening 0.5.
    assert!(press(&mut shell, &mut s, Item::Option(0)).is_empty());
    let stepped = shell.key(&mut s, K::ArrowLeft, None, false, SIZE);
    assert_eq!(stepped, [Output::Event(Event::SliderDrag)]);
    assert!((s.shader_packs[0].values[0] - 0.5).abs() < 1e-6);
    assert!(
        has_foot(&mut shell, &s, Target::Undo),
        "Undo must stay visible while the applied on-disk value still differs"
    );
    assert!(has_foot(&mut shell, &s, Target::Apply));
    // Clicking Undo restores the on-disk value to 0.5 immediately and clears pending.
    let undo = shell
        .foot_at(&s, SIZE)
        .into_iter()
        .find(|f| f.0 == Target::Undo)
        .unwrap();
    let [ux, uy, uw, uh] = undo.1;
    let outputs = shell.click(
        &mut s,
        (ux + uw / 2.0, uy + uh / 2.0),
        SIZE,
        false,
        false,
        false,
    );
    assert!(
        outputs.contains(&Output::Event(Event::NativePackOptions(0))),
        "Undo must rewrite the opening value over the applied one: {outputs:?}"
    );
    assert!(!has_foot(&mut shell, &s, Target::Undo));
    assert!(!has_foot(&mut shell, &s, Target::Apply));
    assert!(
        shell.screen.flush_native(&s).is_empty(),
        "leaving after Undo must not trigger another save/rebuild"
    );
}

#[test]
fn undo_puts_back_the_pick_the_options_and_a_horizon_packs_values() {
    let mut s = settings();
    s.shader_packs.push(horizon_pack().shader_packs.remove(0));
    let mut shell = shell_at(Tab::Screen(0));
    let undo_shows = |shell: &mut Shell<ShaderScreen>, s: &Settings| {
        shell.foot_at(s, SIZE).iter().any(|f| f.0 == Target::Undo)
    };
    press(&mut shell, &mut s, Item::Option(0));
    assert!(undo_shows(&mut shell, &s));
    // Stepped back to how it opened, there is nothing to undo.
    press(&mut shell, &mut s, Item::Option(0));
    assert!(!undo_shows(&mut shell, &s));
    // A changed option, then the Horizon pack picked and its option moved.
    press(&mut shell, &mut s, Item::Option(0));
    shell.show(Tab::Packs);
    let picked = press(&mut shell, &mut s, Item::Pack(2));
    assert!(
        picked.contains(&Output::Event(Event::ShaderOptions)),
        "{picked:?}"
    );
    // The game reads the next pack's options: a Horizon pack has none of these.
    s.shader_options = None;
    // Its slider, a step on from the keyboard, then applied so Undo must write back over it.
    shell.show(Tab::Screen(0));
    shell.set_focus(Some(Target::Row(Item::Option(0))));
    shell.key(&mut s, K::Enter, None, false, SIZE);
    shell.key(&mut s, K::ArrowRight, None, false, SIZE);
    assert_ne!(s.shader_packs[2].values[0], 0.5);
    let apply = shell
        .foot_at(&s, SIZE)
        .into_iter()
        .find(|f| f.0 == Target::Apply)
        .unwrap();
    let [ax, ay, aw, ah] = apply.1;
    let applied = shell.click(
        &mut s,
        (ax + aw / 2.0, ay + ah / 2.0),
        SIZE,
        false,
        false,
        false,
    );
    assert_eq!(applied, [CLICK, Output::Event(Event::NativePackOptions(2))]);
    let undo = shell
        .foot_at(&s, SIZE)
        .into_iter()
        .find(|f| f.0 == Target::Undo);
    let [x, y, w, h] = undo.unwrap().1;
    let outputs = shell.click(
        &mut s,
        (x + w / 2.0, y + h / 2.0),
        SIZE,
        false,
        false,
        false,
    );
    // The pick and the Horizon pack's value are back and saved; the `shaders/` pack's options
    // are back as it opened, to be saved over what picking away saved.
    assert_eq!(s.horizon.shader_pack, "A.zip");
    assert_eq!(s.shader_packs[2].values[0], 0.5);
    for event in [Event::NativePackOptions(2), Event::ShaderPack] {
        assert!(
            outputs.contains(&Output::Event(event.clone())),
            "{outputs:?}"
        );
    }
    assert_eq!(switch(Item::Option(0), &s), Some(false));
    assert!(classic(&s).unwrap().changed);
    assert!(!undo_shows(&mut shell, &s));
}

#[test]
fn undo_before_apply_on_a_horizon_pack_skips_disk_write_and_rebuild() {
    let mut s = horizon_pack();
    let mut shell = shell_at(Tab::Screen(0));
    shell.set_focus(Some(Target::Row(Item::Option(0))));
    shell.key(&mut s, K::Enter, None, false, SIZE);
    shell.key(&mut s, K::ArrowRight, None, false, SIZE);
    assert_ne!(s.shader_packs[0].values[0], 0.5);
    let undo = shell
        .foot_at(&s, SIZE)
        .into_iter()
        .find(|f| f.0 == Target::Undo)
        .unwrap();
    let [x, y, w, h] = undo.1;
    let outputs = shell.click(
        &mut s,
        (x + w / 2.0, y + h / 2.0),
        SIZE,
        false,
        false,
        false,
    );
    assert_eq!(s.shader_packs[0].values[0], 0.5);
    assert!(
        !outputs
            .iter()
            .any(|o| matches!(o, Output::Event(Event::NativePackOptions(_)))),
        "unapplied edits need no save/rebuild on Undo: {outputs:?}"
    );
}

#[test]
fn every_text_is_in_the_language_table() {
    let mut s = settings();
    let (_, mut missed) = lang::scoped(lang::Language::load(&[], "de_de"), || {
        let mut screen = ShaderScreen::default();
        screen.sheets(&s);
        screen.loading = true;
        assert!(!screen.side().is_empty());
        s.shader_packs[0].kind = Kind::Horizon;
        screen.sheets(&s);
        s.shader_packs.clear();
        screen.sheets(&s);
        for text in [
            TITLE,
            PENDING,
            APPLYING,
            "Apply",
            "Undo",
            "Search options",
            RAY_COMPILER,
            RAY_OFF,
            RAY_SETTING_OFF,
        ] {
            lang::get(text);
        }
    });
    // The folder's name and how a value is joined to its name are vanilla's.
    missed.retain(|key| !VANILLA_KEYS.contains(&key.as_str()));
    assert_eq!(missed, Vec::<String>::new());
}
const VANILLA_KEYS: [&str; 3] = ["pack.openFolder", "options.generic_value", "options.off"];

/// Off is the setting's only when `HORIZON_RAY_TRACING` isn't set to override it.
#[test]
fn ray_tracing_is_off_by_the_setting_only_without_the_variable() {
    use crate::graphics::RayTracingMode::{Auto, Off, On};
    assert_eq!(off_note(Off, false), RAY_SETTING_OFF);
    for (setting, overridden) in [(Off, true), (Auto, false), (Auto, true), (On, true)] {
        assert_eq!(
            off_note(setting, overridden),
            RAY_OFF,
            "{setting:?} {overridden}"
        );
    }
}
