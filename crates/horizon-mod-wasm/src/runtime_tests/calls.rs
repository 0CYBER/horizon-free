//! Calls cross by name (#18253): a mod links each call it makes by its name and signature, and
//! the game compares the mod's table of calls with its own when it loads.
use super::*;
use horizon_mod_runtime::dispatch_failures::dispatch_failure_counter as failure_counter;

const NEXT_LONG: (&str, &str) = ("StructureRandom", "next_long");

/// A guest importing `imports` (wasm import names) and answering `CALLS` with `table`; every
/// other export runs `body`.
fn member(imports: &[&str], table: &[(String, u64, bool)], body: &str) -> Vec<u8> {
    member_of(*mod_api::wire::LAYOUT, imports, table, body)
}

/// [`member`], answering core `layout`.
fn member_of(layout: u64, imports: &[&str], table: &[(String, u64, bool)], body: &str) -> Vec<u8> {
    let declared: String = imports
        .iter()
        .enumerate()
        .map(|(i, name)| {
            format!(r#"(import "horizon" "{name}" (func $call{i} (param i32 i32 i32 i32) (result i32)))"#)
        })
        .collect();
    let mut bytes = Writer::new();
    bytes.put(&table.to_vec());
    let stores: String = bytes
        .bytes()
        .iter()
        .enumerate()
        .map(|(offset, byte)| format!("i32.const {} i32.const {byte} i32.store8 ", 4096 + offset))
        .collect();
    wat::parse_str(format!(
        r#"(module
      (@custom "dylink.0" "\01\04\00\00\00\00")
      (import "env" "memory" (memory 1))
      {declared}
      (func (export "horizon_layout") (result i64) i64.const {layout})
      (func (export "horizon_in") (param i32) (result i32) i32.const 512)
      (global $calls (mut i32) (i32.const 0))
      (func (export "horizon_hook") (param i32) (result i64)
        local.get 0 i32.const {calls} i32.eq if (result i64)
          {stores} i64.const {answer}
        else
          global.get $calls i32.const 1 i32.add global.set $calls {body}
        end))"#,
        calls = mod_api::wire::CALLS as i32,
        answer = (4096u64 << 32) | bytes.bytes().len() as u64,
    ))
    .unwrap()
}

fn load(members: &[(&str, &[u8])]) -> Result<Vec<WasmMod>, Refusal> {
    let members: Vec<_> = members
        .iter()
        .map(|(name, module)| Member { name, module })
        .collect();
    WasmMod::instantiate(&engine().unwrap(), DEFAULT_GROUP_MEMORY_MIB, &members, None)
}

/// [`load`] of one mod whose `uses.json` lists the calls `uses`.
fn load_using(module: &[u8], uses: &[&str]) -> Result<WasmMod, Refusal> {
    let uses = uses.iter().collect();
    let engine = engine().unwrap();
    let members = [Member {
        name: "test",
        module,
    }];
    let layouts = crate::link::Layout::read_together(&engine, &members, None)
        .into_iter()
        .collect::<Result<_, _>>()
        .map_err(Refusal::from_link)?;
    WasmMod::instantiate_using(
        &engine,
        DEFAULT_GROUP_MEMORY_MIB,
        &members,
        layouts,
        Some(&uses),
    )
    .map(|mut mods| mods.remove(0))
}

/// Runs an export of `module`, with a structure random that must not be reached.
fn run(module: &WasmMod, id: u32) -> Option<i64> {
    let mut random = Random(|| panic!("a changed call reached the game"));
    let mut frame = Frame::default();
    frame.set_structure_random_mut(&mut random);
    module.call(CallClass::Hook, frame, id, None, |_| {}, |r| r.take())
}

/// The game's own entry for `key`, as a mod built against this game answers it.
fn entry(key: &str) -> (String, u64, bool) {
    let (_, layout, export) = mod_api::call_layouts()
        .into_iter()
        .find(|(k, ..)| *k == key)
        .unwrap_or_else(|| panic!("the game has no call {key}"));
    (key.to_owned(), layout, export)
}

fn import(call: (&str, &str)) -> &'static str {
    crate::calls::import_name(call.0, call.1).unwrap()
}

#[test]
fn a_call_linked_by_name_reaches_the_games_method() {
    crate::test_stack::on_guest_stack(|| {
        let name = import(NEXT_LONG);
        let bytes = member(
            &[name],
            &[entry(crate::calls::key(name))],
            "i32.const 0 i32.const 0 i32.const 2048 i32.const 8 call $call0 drop i64.const 8796093022216",
        );
        let module = load(&[("test", &bytes)]).unwrap().remove(0);
        let mut random = Random(|| 41);
        let mut frame = Frame::default();
        frame.set_structure_random_mut(&mut random);
        assert_eq!(
            module.call(CallClass::Hook, frame, 7, None, |_| {}, |r| r.take::<i64>()),
            Some(41)
        );
    })
}

#[test]
fn old_wasm_clipboard_imports_are_refused_until_rebuilt() {
    assert_eq!(
        crate::boundary::WASM_DENIED_KEYS,
        horizon_mod_package::manifest::WASM_DENIED_CALLS
    );
    crate::test_stack::on_guest_stack(|| {
        for call in [
            ("ClientHost", "clipboard_text"),
            ("ClientHost", "set_clipboard_text"),
        ] {
            let name = import(call);
            let key = crate::calls::key(name);
            let bytes = member(&[name], &[entry(key)], "i64.const 0");
            assert_eq!(
                load(&[("old_widget", &bytes)])
                    .err()
                    .expect("clipboard import must be refused"),
                Refusal::Denied {
                    call: key.to_owned(),
                }
            );
        }
    })
}

#[test]
fn a_call_whose_signature_changed_is_refused_naming_it() {
    crate::test_stack::on_guest_stack(|| {
        let bytes = member(
            &["StructureRandom::next_long#0000000000000000"],
            &[],
            "unreachable",
        );
        let refusal = load(&[("test", &bytes)]).err().unwrap();
        assert_eq!(
            refusal,
            Refusal::Call {
                call: "StructureRandom::next_long".into(),
                changed: true
            }
        );
        assert!(refusal.to_string().contains("`StructureRandom::next_long`"));
    })
}

#[test]
fn a_call_the_game_no_longer_has_is_refused_naming_it() {
    crate::test_stack::on_guest_stack(|| {
        let bytes = member(
            &["StructureRandom::next_gone#0000000000000000"],
            &[],
            "unreachable",
        );
        assert_eq!(
            load(&[("test", &bytes)]).err().unwrap(),
            Refusal::Call {
                call: "StructureRandom::next_gone".into(),
                changed: false
            }
        );
    })
}

/// Linking matches the signature; a type the call reaches whose wire layout changed is caught by
/// the table, before the mod runs anything.
#[test]
fn a_call_reaching_a_type_whose_layout_changed_is_refused_naming_it() {
    crate::test_stack::on_guest_stack(|| {
        let name = import(NEXT_LONG);
        let (key, layout, export) = entry(crate::calls::key(name));
        let bytes = member(&[name], &[(key, layout ^ 1, export)], "unreachable");
        assert_eq!(
            load(&[("test", &bytes)]).err().unwrap(),
            Refusal::Call {
                call: "StructureRandom::next_long".into(),
                changed: true
            }
        );
    })
}

const CALLS_FIRST: &str =
    "i32.const 0 i32.const 0 i32.const 2048 i32.const 8 call $call0 drop i64.const 8796093022216";

/// Every mod imports its whole SDK. A changed call the mod's source never names doesn't refuse
/// it; made anyway, it stops the mod before a byte of it is read.
#[test]
fn a_changed_call_the_mod_does_not_use_loads_and_stops_the_mod_if_made() {
    crate::test_stack::on_guest_stack(|| {
        let name = import(NEXT_LONG);
        let (key, layout, export) = entry(crate::calls::key(name));
        let relaid = member(&[name], &[(key, layout ^ 1, export)], CALLS_FIRST);
        let resigned = member(
            &["StructureRandom::next_long#0000000000000000"],
            &[],
            CALLS_FIRST,
        );
        let gone = member(
            &["StructureRandom::next_gone#0000000000000000"],
            &[],
            CALLS_FIRST,
        );
        for bytes in [relaid, resigned, gone] {
            let module = load_using(&bytes, &["BookScreen::add_text"]).unwrap();
            assert!(!module.is_stopped());
            assert_eq!(run(&module, 7), None);
            assert!(module.is_stopped());
            assert!(matches!(
                load_using(
                    &bytes,
                    &["StructureRandom::next_long", "StructureRandom::next_gone"]
                ),
                Err(Refusal::Call { .. })
            ));
        }
    })
}

/// The clipboard stays out of reach: a mod that only links the calls loads, and an old widget
/// that makes one stops the mod.
#[test]
fn a_denied_call_the_mod_does_not_use_never_reaches_the_game() {
    crate::test_stack::on_guest_stack(|| {
        let name = import(("ClientHost", "set_clipboard_text"));
        let bytes = member(&[name], &[entry(crate::calls::key(name))], CALLS_FIRST);
        assert!(matches!(
            load_using(&bytes, &["prelude::ScreensClientHost::set_clipboard_text"]),
            Err(Refusal::Denied { .. })
        ));
        let module = load_using(&bytes, &["BookScreen::add_text"]).unwrap();
        assert_eq!(run(&module, 7), None);
        assert!(module.is_stopped());
    })
}

/// A changed callback the mod doesn't have is answered as absent. One the mod did give the game
/// is never called with bytes it would misread: the mod stops.
#[test]
fn a_changed_export_is_never_called() {
    crate::test_stack::on_guest_stack(|| {
        let id = |key: &str| {
            let (owner, name) = key.split_once("::").unwrap();
            crate::boundary::export_id(owner, name).unwrap()
        };
        for (key, stops) in [
            ("Hooks::server_stopped", false),
            ("CommandArgumentType::parse", true),
        ] {
            let (key, layout, export) = entry(key);
            let bytes = member(&[], &[(key.clone(), layout ^ 1, export)], "unreachable");
            let module = load_using(&bytes, &["BookScreen::add_text"]).unwrap();
            assert_eq!(run(&module, id(&key)), None, "{key}");
            assert_eq!(module.is_stopped(), stops, "{key}");
            // A part it gives the game now is refused, not registered dead.
            assert_eq!(module.check_prepared_hooks(&[]).is_err(), stops, "{key}");
            assert!(load_using(&bytes, &[key.as_str()]).is_err(), "{key}");
        }
    })
}

/// A hook that crosses under another name than its Rust one is told apart by that name: the game
/// calls neither one the mod has in another form nor one it lacks.
#[test]
fn a_renamed_export_is_known_changed_or_missing_by_its_wire_name() {
    let uses = ["BookScreen::add_text"].iter().collect();
    let table: Vec<_> = (mod_api::call_layouts().into_iter())
        .map(|(key, hash, export)| (key.to_owned(), hash, export))
        .collect();
    let (hashing, newest) = crate::calls::of_core(*mod_api::wire::LAYOUT).unwrap();
    let (_, game) = hashing.revision_of(&table, newest);
    for (owner, rust, wire) in [
        ("BlockPart", "neighbor_changed", "neighbor_changed_v1"),
        ("BlockPart", "neighbor_changed_v2", "neighbor_changed"),
        ("ItemPart", "use_animation", "use_animation_v1"),
        ("ItemPart", "use_animation_v2", "use_animation"),
    ] {
        let id = crate::boundary::export_id(owner, rust).unwrap();
        let key = format!("{owner}::{wire}");
        let at = table.iter().position(|(call, ..)| *call == key).unwrap();
        let older = |table: &[(String, u64, bool)]| {
            let none = Default::default();
            let older = crate::calls::check(game, table, &none, &Default::default(), Some(&uses));
            let older = older.unwrap();
            (older.changed, older.missing)
        };
        let mut other = table.clone();
        other[at].1 ^= 1;
        assert_eq!(older(&other), (vec![id], vec![]), "{key} changed");
        other.remove(at);
        assert_eq!(older(&other), (vec![], vec![id]), "{key} missing");
    }
}

/// Without the answer to what a part subscribes to, every callback of the part would be off with
/// nothing said: the mod is refused, used or not.
#[test]
fn a_part_that_cannot_say_what_it_subscribes_to_refuses_the_mod() {
    crate::test_stack::on_guest_stack(|| {
        for (query, callback) in [
            ("BlockPart::block_subscribed", "BlockPart::random_tick"),
            (
                "BlockEntityPart::block_entity_subscribed",
                "BlockEntityPart::block_entity_tick",
            ),
            ("ItemPart::item_subscribed", "ItemPart::use_item"),
            ("MenuPart::menu_subscribed", "MenuPart::menu_screen"),
            ("FluidPart::fluid_subscribed", "FluidPart::fluid_rules"),
        ] {
            let (key, layout, export) = entry(query);
            let changed = [(key, layout ^ 1, export)];
            let lacking = [entry(callback)];
            for table in [&changed, &lacking] {
                let bytes = member(&[], table, "unreachable");
                let refusal = load_using(&bytes, &["BookScreen::add_text"]).err().unwrap();
                assert_eq!(
                    refusal,
                    Refusal::Call {
                        call: query.into(),
                        changed: true
                    }
                );
            }
            let bytes = member(&[], &[entry(query)], "unreachable");
            assert!(load_using(&bytes, &["BookScreen::add_text"]).is_ok());
        }
    })
}

/// A mod of a published SDK hashes its calls without the codecs they reach; a mod of this build
/// has them in. Each is compared with the game's calls in its own form.
#[test]
fn a_mod_of_a_compatible_sdk_answers_calls_without_their_codecs() {
    crate::test_stack::on_guest_stack(|| {
        let name = import(("Host", "item_key"));
        let now = entry(crate::calls::key(name));
        let before = mod_api::call_layouts_before_codecs()
            .into_iter()
            .find(|(key, ..)| *key == now.0)
            .map(|(key, hash, export)| (key.to_owned(), hash, export))
            .unwrap();
        assert_ne!(now, before, "`Identifier` crosses by a codec");
        let ours = *mod_api::wire::LAYOUT;
        let theirs = horizon_mod_package::manifest::WASM_COMPATIBLE_CORES[0].compiled;
        for (core, call, loads) in [
            (ours, &now, true),
            (theirs, &before, true),
            (ours, &before, false),
            (theirs, &now, false),
        ] {
            let module = member_of(core, &[name], std::slice::from_ref(call), "unreachable");
            assert_eq!(
                load(&[("test", &module)]).is_ok(),
                loads,
                "{core:x} {call:x?}"
            );
        }
    });
}

/// The core of the SDKs published 23 to 25 December 2026 (0342a42b the latest) changed only
/// because a shared codec changed: its mods hash their calls with codecs, as this build's do, and
/// without them they are refused.
#[test]
fn a_mod_of_a_previous_sdk_answers_calls_with_their_codecs() {
    crate::test_stack::on_guest_stack(|| {
        let name = import(("Host", "item_key"));
        let now = entry(crate::calls::key(name));
        let before = mod_api::call_layouts_before_codecs()
            .into_iter()
            .find(|(key, ..)| *key == now.0)
            .map(|(key, hash, export)| (key.to_owned(), hash, export))
            .unwrap();
        assert_ne!(now, before, "`Identifier` crosses by a codec");
        let previous = 0xcf60_854d_a4c8_4b29;
        for (call, loads) in [(&now, true), (&before, false)] {
            let module = member_of(previous, &[name], std::slice::from_ref(call), "unreachable");
            assert_eq!(
                load(&[("test", &module)]).is_ok(),
                loads,
                "{previous:x} {call:x?}"
            );
        }
    });
}

/// A mod of an older core is spoken to in the newest revision its core had, so a package list
/// with a `both_optional` side leaves that package out instead of encoding a case the mod's
/// decoder does not know.
#[test]
fn an_older_mod_initializes_beside_a_both_optional_package() {
    crate::test_stack::on_guest_stack(|| {
        let core = horizon_mod_package::manifest::WASM_COMPATIBLE_CORES
            .iter()
            .find(|core| core.revision == 8)
            .unwrap()
            .compiled;
        let name = import(("StructureRandom", "next_long"));
        let key = crate::calls::key(name);
        let table = mod_api::wire::layouts_of(8, || entry(key));
        let bytes = member_of(
            core,
            &[name],
            &[table],
            "local.get 0 i32.const -256 i32.eq if (result i64) i64.const 0 else unreachable end",
        );
        let module = load(&[("test", &bytes)]).unwrap().remove(0);
        assert_eq!(module.wire_revision(), 8);
        let inventory = vec![
            mod_api::PackageInfo::new(
                "plain".into(),
                "1.0.0".into(),
                mod_api::PackageKind::Code,
                mod_api::Side::Both,
                vec!["plain".into()],
                Vec::new(),
            ),
            mod_api::PackageInfo::new(
                "optional".into(),
                "1.0.0".into(),
                mod_api::PackageKind::Code,
                mod_api::Side::BothOptional,
                vec!["optional".into()],
                Vec::new(),
            ),
        ];
        let init = module.call(
            CallClass::Load,
            Frame::default(),
            mod_api::wire::INIT,
            None,
            |w| w.put(inventory.as_slice()),
            |_| Ok(()),
        );
        assert_eq!(init, Some(()));
        assert!(!module.is_stopped());
    });
}

/// `COMPATIBLE_CORES` holds only while the transport is what those SDKs were built with, and the
/// core hash covers all of it: its values, its payloads, the file roots and the codecs every call
/// shares. When this fails, the transport changed: clear the list, then put the new value here.
#[test]
fn compatible_cores_end_with_the_transport() {
    use crate::calls::of_core;
    let core = *mod_api::wire::LAYOUT;
    assert_eq!(core, 0x447c_9430_a9ee_3e7d, "{core:#x}");
    assert!(of_core(core).is_some());
    assert!(of_core(core ^ 1).is_none());
}

/// A mod built when `data_map_value` had another access level answers another hash for it (the
/// generator's `a_calls_access_is_part_of_its_hash`): it is refused, naming the call, before it
/// could call into a phase that now refuses it. A mod that doesn't import that call loads.
#[test]
fn a_call_whose_access_changed_is_refused_and_other_mods_load() {
    crate::test_stack::on_guest_stack(|| {
        let name = import(("Backend", "data_map_value"));
        let (key, layout, export) = entry(crate::calls::key(name));
        let built_before = member(&[name], &[(key, layout ^ 1, export)], "unreachable");
        assert_eq!(
            load(&[("test", &built_before)]).err().unwrap(),
            Refusal::Call {
                call: "Backend::data_map_value".into(),
                changed: true
            }
        );
        let other = import(NEXT_LONG);
        let unaffected = member(&[other], &[entry(crate::calls::key(other))], "unreachable");
        assert!(load(&[("test", &unaffected)]).is_ok());
    })
}

/// A call more phases may make than when the mod was built is the same call to it, whichever way
/// its SDK hashes: with the codecs a call reaches or, a published one's, without.
#[test]
fn a_call_whose_access_widened_loads() {
    crate::test_stack::on_guest_stack(|| {
        let was = |name: &str| {
            mod_api::call_layouts_of_narrower_access()
                .into_iter()
                .find(|(key, ..)| *key == crate::calls::key(name))
                .unwrap()
        };
        let theirs = horizon_mod_package::manifest::WASM_COMPATIBLE_CORES[0].compiled;
        let name = import(("ClientHost", "mod_screen_open"));
        let (key, hash, codecs) = was(name);
        assert_eq!(codecs, 0);
        // What the published SDK 7ec3f5b4 answers for it, from before its access widened.
        assert_eq!(hash, 0x68fc_0b9e_ba5a_300c);
        let module = member_of(
            theirs,
            &[name],
            &[(key.to_owned(), hash, false)],
            "unreachable",
        );
        assert!(load(&[("test", &module)]).is_ok());

        let name = import(("Backend", "data_map_value"));
        let (key, hash, codecs) = was(name);
        assert_ne!(codecs, 0, "`Identifier` crosses by a codec");
        let now = mod_api::wire::layout_mix(hash, codecs);
        for (core, hash, loads) in [
            (*mod_api::wire::LAYOUT, now, true),
            (*mod_api::wire::LAYOUT, hash, false),
            (theirs, hash, true),
            (theirs, now, false),
        ] {
            let module = member_of(
                core,
                &[name],
                &[(key.to_owned(), hash, false)],
                "unreachable",
            );
            assert_eq!(load(&[("test", &module)]).is_ok(), loads, "{core:x}");
        }
    })
}

/// A mod built when a type had fewer fields or cases hashes the calls that reach it as its SDK
/// did. The game finds that SDK's revision and speaks it, and still refuses a call that differs.
#[test]
fn a_mod_built_before_a_type_grew_loads_and_is_spoken_to_as_then() {
    crate::test_stack::on_guest_stack(|| {
        let theirs = horizon_mod_package::manifest::WASM_COMPATIBLE_CORES[0].compiled;
        // Its `PoseOp`s have had `Rotate` since revision 1.
        let name = import(("DrawContext", "gui_paint"));
        let key = crate::calls::key(name);
        let at = |revision| {
            mod_api::wire::layouts_of(revision, || {
                (mod_api::call_layouts_before_codecs().into_iter())
                    .find(|(call, ..)| *call == key)
                    .map(|(_, hash, export)| (key.to_owned(), hash, export))
                    .unwrap()
            })
        };
        let first = at(0);
        assert_ne!(first, at(mod_api::wire::REVISION));
        let load = |core, call: (String, u64, bool)| {
            load(&[("test", &member_of(core, &[name], &[call], "unreachable"))])
        };
        let revision = |mods: Vec<WasmMod>| {
            (mods[0].running.group.lock().unwrap())
                .store
                .data()
                .revision
        };
        let old = load(theirs, first.clone()).unwrap();
        assert_eq!(revision(old), 0);
        let now = load(*mod_api::wire::LAYOUT, entry(crate::calls::key(name))).unwrap();
        assert_eq!(revision(now), mod_api::wire::REVISION);
        let (key, hash, export) = first;
        assert!(load(theirs, (key, hash ^ 1, export)).is_err());
    })
}

/// An SDK before polygon offset still registers its own pipeline after a newer mod's decal.
#[test]
fn depth_bias_survives_registration_by_a_wasm_guest_of_either_revision() {
    use mod_api::__private::game::RegistrationContextNew;
    use mod_api::{
        Hooks, Identifier, PipelineBlend, PipelineDepthBias, RegisterRenderPipelinesEvent,
        RegistrationContext, RenderPipeline, WorldDepth,
    };

    crate::test_stack::on_guest_stack(|| {
        let pipeline = |name| {
            let id = Identifier::parse(name).unwrap();
            RenderPipeline::new(
                id.clone(),
                id,
                PipelineBlend::Translucent,
                WorldDepth::Tested,
            )
        };
        let decal = pipeline("first:decal").depth_bias(PipelineDepthBias::new(-1., -10).unwrap());
        let key = "Hooks::register_render_pipelines";
        // The published a397caea SDK's wire_layouts entry, before mixing in codec hashes.
        let published = mod_api::wire::layouts_of(7, mod_api::call_layouts_before_codecs);
        assert!(published.contains(&(key, 0x7e0b_0915_da4e_ab51, true)));
        let old = mod_api::wire::layouts_of(7, || entry(key));
        for (revision, tamper) in [(7, false), (7, true), (mod_api::wire::REVISION, false)] {
            let mut second = pipeline("test:stripe");
            let hook = if revision == 7 {
                old.clone()
            } else {
                second = second.depth_bias(PipelineDepthBias::default());
                entry(key)
            };
            let mut returned = [decal.clone(), second];
            if tamper {
                returned[0].depth = WorldDepth::ThroughWalls;
            }
            let mut reply = Writer::for_revision(revision);
            reply.put(returned.as_slice());
            let stores: String = reply
                .bytes()
                .iter()
                .enumerate()
                .map(|(i, byte)| format!("i32.const {} i32.const {byte} i32.store8 ", 2048 + i))
                .collect();
            let body = format!(
                "{stores} i64.const {}",
                (2048u64 << 32) | reply.bytes().len() as u64
            );
            let bytes = member(&[], &[hook], &body);
            let module = load(&[("test", &bytes)]).unwrap().remove(0);
            let mut pipelines = vec![decal.clone()];
            module.register_render_pipelines(
                &RegistrationContext::new(),
                &mut RegisterRenderPipelinesEvent {
                    pipelines: &mut pipelines,
                },
            );
            if tamper {
                assert_eq!(pipelines, std::slice::from_ref(&decal));
            } else {
                assert_eq!(pipelines, returned, "revision {revision}");
            }
        }
    })
}

/// A guest with no use list has to link *all* these imports and answer all
/// these exports at the same revision. The entries come from `wire_layouts`
/// at f1bb66f3, 11cd4438 and 7ec3f5b4, including the four hooks fixed first in
/// #27667 and the subscription queries each affected part has to answer.
#[test]
fn the_published_sdks_load_without_a_list_of_used_calls() {
    crate::test_stack::on_guest_stack(|| {
        for revision in [0, 1, 2] {
            let mut rows = vec![
                (
                    "Backend::level_mod_forced_chunks",
                    0x7501_09a6_a8e2_80fd,
                    false,
                ),
                (
                    "BackendMut::chunk_set_mod_forced",
                    0x080e_397e_f501_1c6b,
                    false,
                ),
                (
                    "BackendMut::chunk_set_transient_forced",
                    0xd50a_67a1_7d03_0d86,
                    false,
                ),
                (
                    "BlockEntityPart::block_entity_on_load",
                    0x5b82_5b30_429e_2520,
                    true,
                ),
                (
                    "BlockEntityPart::block_entity_subscribed",
                    0xf205_136e_963e_6ba7,
                    true,
                ),
                (
                    "BlockEntityPart::block_entity_update_tag",
                    0x7eef_53ec_9d28_a51d,
                    true,
                ),
                ("BlockPart::block_subscribed", 0x65cf_0724_6e3e_cd14, true),
                ("BlockPart::neighbor_changed", 0x4070_bddc_10bc_195a, true),
                (
                    "BlockPart::state_for_placement",
                    0xa6a2_1d50_669b_f682,
                    true,
                ),
                (
                    "ClientHost::instance_group_destroy",
                    0xd755_928b_e995_955d,
                    false,
                ),
                (
                    "ClientHost::instance_group_set_len",
                    0x6576_9984_dc93_34e7,
                    false,
                ),
                (
                    "ClientHost::instance_group_set_transform",
                    0x8144_1f2c_514c_7c83,
                    false,
                ),
                (
                    "ClientHost::instance_group_write",
                    0xbe80_3207_b816_801a,
                    false,
                ),
                ("Hooks::apply_effect_tick", 0x1283_84e8_2e6c_69f5, true),
                ("Hooks::arm_pose_transform", 0xdb3d_fc68_d2b7_bcf2, true),
                ("Hooks::explosion_detonate", 0xdb33_390b_34f5_0b0a, true),
                ("Hooks::get_arm_pose", 0x96b4_65e3_a82a_7839, true),
                ("Hooks::panel_event", 0x7903_ceec_6f66_e153, true),
                ("Hooks::subscribed", 0x6e6a_0f5e_2ee5_0088, true),
                ("Hooks::validate_tickets", 0x845b_f800_03ad_b7c8, true),
                ("InstanceGroups::create_group", 0x74d2_a001_38b8_13fc, false),
                ("ItemPart::item_subscribed", 0xc0b0_e730_4c6e_94e3, true),
                ("ItemPart::use_animation", 0x311c_d627_6f41_0acc, true),
                (
                    "Registrar::register_ticket_controller",
                    0x1b91_1eaf_fbf5_70e1,
                    false,
                ),
                (
                    "WorldDrawContext::draw_instance_group",
                    0x8ba1_313b_1325_c6f2,
                    false,
                ),
                (
                    "WorldDrawContext::draw_model_instances",
                    0xed10_89d9_f12f_5d59,
                    false,
                ),
            ];
            if revision == 0 {
                rows.push((
                    "Hooks::item_attribute_modifier",
                    0x4d9c_e0ac_5496_8489,
                    true,
                ));
            } else {
                rows.extend([
                    (
                        "BlockEntityPart::can_place_item",
                        0x6e6a_5d6d_2f6e_f3ca,
                        true,
                    ),
                    (
                        "Hooks::item_attribute_modifier",
                        0x94dd_2c13_779a_5167,
                        true,
                    ),
                ]);
            }
            if revision < 2 {
                rows.extend([
                    ("Hooks::living_breathe", 0x460c_70fc_7802_b14a, true),
                    ("Hooks::server_list_ping", 0x5752_c350_e75e_fdb4, true),
                    ("SpecialModelRenderer::extract", 0xb15a_2f40_3769_7417, true),
                    (
                        "held-SpecialModelRenderer::extract",
                        0x38e7_abca_6df9_7728,
                        false,
                    ),
                ]);
            } else {
                rows.extend([
                    (
                        "BackendMut::level_request_chunk",
                        0xa3fa_fa41_c1df_fd78,
                        false,
                    ),
                    ("Hooks::living_breathe", 0x5f92_c954_2c06_f4e9, true),
                    ("Hooks::server_list_ping", 0xe916_0229_daa1_3009, true),
                    ("SpecialModelRenderer::extract", 0x78f5_8c3c_5e3f_f344, true),
                    (
                        "held-SpecialModelRenderer::extract",
                        0x4934_b11f_ad89_4daf,
                        false,
                    ),
                ]);
            }
            let imports: Vec<_> = rows
                .iter()
                .filter(|(_, _, export)| !export)
                .map(|(key, ..)| import(key.split_once("::").unwrap()))
                .collect();
            let table: Vec<_> = rows
                .into_iter()
                .map(|(key, hash, export)| (key.to_owned(), hash, export))
                .collect();
            let guest = member_of(0xffd4_4b2f_4c3e_f9db, &imports, &table, "unreachable");
            let mods = load(&[("published", &guest)]).unwrap();
            assert_eq!(mods[0].wire_revision(), revision);
        }
    })
}

/// Hooks whose events got fields after the SDK of c666da0ce8 (revision 3) hash for its mods as that
/// SDK's own table has them (the `wire_layouts` example at that commit).
#[test]
fn hooks_whose_events_grew_keep_the_hashes_of_the_published_sdk() {
    let published = [
        ("Hooks::living_heal", 0xdec3e9623d8548e3),
        ("Hooks::living_jump_power", 0x5cebeda17e19bc88),
        ("Hooks::living_speed", 0x58af219f62b8bfc5),
        ("Hooks::living_flying_speed", 0x0060a059a5fa8881),
        ("Hooks::entity_leave_level", 0x1504379738d542ad),
    ];
    let at = |revision| -> std::collections::HashMap<_, _> {
        mod_api::wire::layouts_of(revision, mod_api::call_layouts_before_codecs)
            .into_iter()
            .map(|(call, hash, _)| (call, hash))
            .collect()
    };
    let (then, now) = (at(3), at(mod_api::wire::REVISION));
    for (call, hash) in published {
        assert_eq!(then[call], hash, "{call}");
        assert_ne!(now[call], hash, "{call}");
    }
}

/// `neighbor_changed` got a host that writes in revision 3. A mod built before is lent the one it
/// knows, which reads the level, though its SDK had the writing calls for other hooks.
#[test]
fn an_older_mod_cannot_write_blocks_in_neighbor_changed() {
    #[derive(Default)]
    struct Level {
        asked: std::cell::Cell<bool>,
        removed: bool,
    }
    impl mod_api::LevelHost for Level {}
    impl mod_api::LevelRandomHost for Level {}
    impl mod_api::LevelTicksHost for Level {
        fn has_neighbor_signal(&self, _: [i32; 3]) -> bool {
            self.asked.set(true);
            false
        }
    }
    impl mod_api::LevelWriteHost for Level {
        fn remove_block(&mut self, _: [i32; 3], _: bool) -> bool {
            self.removed = true;
            true
        }
    }
    crate::test_stack::on_guest_stack(|| {
        let imports = [
            import(("LevelTicksHost", "has_neighbor_signal")),
            import(("LevelWriteHost", "remove_block")),
        ];
        let calls = [
            crate::calls::key(imports[0]),
            crate::calls::key(imports[1]),
            "BlockPart::neighbor_changed",
            "BlockPart::block_subscribed",
        ];
        // It asks for the signal at 0, 0, 0, then removes the block there.
        let body = "i32.const 1024 i32.const 12 i32.const 2048 i32.const 8 call $call0 drop \
                    i32.const 1024 i32.const 13 i32.const 2048 i32.const 8 call $call1 drop \
                    i64.const 0";
        mod_api::__private::resolve_block_keys(["minecraft:stone"], |_| {
            let empty = std::collections::BTreeMap::new();
            horizon_mod_runtime::block_definitions::BlockDefinition::new(&[&empty], 0)
                .map_err(|error| format!("{error:?}"))
        })
        .unwrap();
        let told = |revision| {
            let core = match revision {
                0..=2 => horizon_mod_package::manifest::WASM_COMPATIBLE_CORES[0].compiled,
                _ => horizon_mod_package::manifest::WASM_COMPATIBLE_CORES[1].compiled,
            };
            let table: Vec<_> = mod_api::wire::layouts_of(revision, || {
                (mod_api::call_layouts_before_codecs().into_iter())
                    .filter(|(call, ..)| calls.contains(call))
                    .map(|(call, hash, export)| (call.to_owned(), hash, export))
                    .collect()
            });
            assert_eq!(table.len(), calls.len());
            let bytes = member_of(core, &imports, &table, body);
            let module = load(&[("test", &bytes)]).unwrap().remove(0);
            let part = WasmHandler {
                module: module.downgrade(),
                index: Id(1),
            };
            let block = mod_api::__private::block_key("minecraft:stone").unwrap();
            let mut level = Level::default();
            mod_api::BlockPart::neighbor_changed_v2(
                &part,
                &mut level,
                &mut mod_api::NeighborChangedV2Event {
                    dimension: mod_api::LevelDimension::Overworld,
                    pos: mod_api::BlockPos::new(0, 0, 0),
                    state: mod_api::BlockStateRecord::new(block, 0).into(),
                    changed: block,
                    moved: false,
                },
            );
            (level.asked.get(), level.removed)
        };
        assert_eq!(told(2), (true, false));
        assert_eq!(told(3), (true, true));
    })
}

/// The generator's order of the access levels is what the phases allow.
#[test]
fn a_narrower_access_allows_no_phase_the_wider_one_does_not() {
    use mod_api::__private::{LoadAccess, ModPhase, PhaseOwner, access_allowed};
    mod_api::__private::initialize().unwrap();
    let levels = [
        ("WorldOnly", LoadAccess::WorldOnly),
        ("Metadata", LoadAccess::Metadata),
        ("ClientSetup", LoadAccess::ClientSetup),
        ("PublishedResources", LoadAccess::PublishedResources),
    ];
    let allowed = |access| {
        [
            ModPhase::Packages,
            ModPhase::Registration,
            ModPhase::Setup,
            ModPhase::Config,
            ModPhase::World,
            ModPhase::Reloading,
        ]
        .map(|phase| {
            let _phase = PhaseOwner::scope(phase);
            access_allowed("data_map_value", access)
        })
    };
    for (name, access) in levels {
        let listed = horizon_mod_api_gen::no_wider_than(name);
        for (other, narrower) in levels.iter().filter(|(other, _)| *other != name) {
            let within = allowed(*narrower)
                .iter()
                .zip(allowed(access))
                .all(|(narrow, wide)| !narrow || wide);
            assert_eq!(listed.contains(other), within, "{other} within {name}");
        }
    }
}

#[test]
fn an_export_whose_hash_changed_is_refused_before_it_is_called() {
    crate::test_stack::on_guest_stack(|| {
        let (key, layout, export) = entry("Hooks::server_stopped");
        let bytes = member(&[], &[(key, layout ^ 1, export)], "unreachable");
        assert_eq!(
            load(&[("test", &bytes)]).err().unwrap(),
            Refusal::Call {
                call: "Hooks::server_stopped".into(),
                changed: true
            }
        );
    })
}

#[test]
fn an_export_the_game_dropped_is_refused_naming_it() {
    crate::test_stack::on_guest_stack(|| {
        // Its trait's only export: the game has nothing left of the trait to compare it with.
        for gone in ["Hooks::gone_hook", "GoneTrait::only_export"] {
            let bytes = member(&[], &[(gone.into(), 1, true)], "unreachable");
            assert_eq!(
                load(&[("test", &bytes)]).err().unwrap(),
                Refusal::Call {
                    call: gone.into(),
                    changed: false
                }
            );
        }
    })
}

/// A mod built before an export existed loads; a call of that export answers that the mod has
/// none, without stopping it or counting as a failed dispatch.
#[test]
fn an_export_added_after_the_mod_was_built_is_answered_as_absent() {
    crate::test_stack::on_guest_stack(|| {
        let refusal = (512u64 << 32) | u64::from(u32::MAX);
        let bytes = member(&[], &[], &format!("i64.const {refusal}"));
        let module = load(&[("test", &bytes)]).unwrap().remove(0);
        let id = crate::boundary::export_id("Hooks", "server_stopped").unwrap();
        let failures = failure_counter();
        let before = failures.get();
        assert_eq!(
            module.call(
                CallClass::Hook,
                Frame::default(),
                id,
                None,
                |_| {},
                |r| r.take::<()>()
            ),
            None
        );
        assert_eq!(failures.get(), before);
        assert!(!module.is_stopped());
    })
}

/// A call whose arguments hold a case added after the mod was built is skipped before it
/// reaches the mod, without counting as a failed dispatch; another argument that can't be
/// written, and the guest's own refusal, still count.
#[test]
fn a_call_with_a_value_newer_than_the_mod_is_skipped_without_a_failure() {
    crate::test_stack::on_guest_stack(|| {
        let refusal = (512u64 << 32) | u64::from(u32::MAX);
        let bytes = member(&[], &[], &format!("i64.const {refusal}"));
        let module = load(&[("test", &bytes)]).unwrap().remove(0);
        let call = |fail: Option<WireError>| {
            let answer = module.call(
                CallClass::Hook,
                Frame::default(),
                7,
                None,
                |w| {
                    if let Some(error) = fail {
                        w.fail(error);
                    }
                },
                |r| r.take::<()>(),
            );
            assert_eq!(answer, None);
        };
        let failures = failure_counter();
        let before = failures.get();
        call(Some(WireError::Newer("Draw::Texture")));
        assert_eq!(failures.get(), before);
        assert!(crate::runtime::take_refusal().contains("`Draw::Texture` is newer than the mod"));
        call(Some(WireError::Depth));
        assert_eq!(failures.get(), before + 1);
        // The guest itself refuses: its export was never reached by the calls above.
        call(None);
        assert_eq!(failures.get(), before + 2);
        assert!(!module.is_stopped());
    })
}

#[test]
fn a_linked_group_built_against_different_apis_is_refused() {
    crate::test_stack::on_guest_stack(|| {
        let older = member(&[], &[], "unreachable");
        let newer = member(&[], &[entry("Hooks::server_stopped")], "unreachable");
        assert_eq!(
            load(&[("liba.so", &older), ("libb.so", &newer)])
                .err()
                .unwrap(),
            Refusal::MixedGroup {
                first: "liba.so".into(),
                second: "libb.so".into()
            }
        );
        assert!(load(&[("liba.so", &older), ("libb.so", &older)]).is_ok());
    })
}

/// A change to any value the transport uses (a reserved id, the group state's size or a word's
/// place) changes the core layout, so a mod built before it is refused at load.
#[test]
fn a_changed_transport_value_refuses_the_mod() {
    crate::test_stack::on_guest_stack(|| {
        let complete = |core: u64| mod_api::wire::layout_mix(core, mod_api::prepared_abi_layout());
        assert_eq!(
            complete(mod_api::wire_core_layout_with(mod_api::wire::PROTOCOL)),
            *mod_api::wire::LAYOUT
        );
        let changed = |name: &str| {
            let protocol: Vec<(&str, u64)> = mod_api::wire::PROTOCOL
                .iter()
                .map(|&(n, value)| (n, if n == name { value + 1 } else { value }))
                .collect();
            complete(mod_api::wire_core_layout_with(&protocol))
        };
        for &(name, _) in mod_api::wire::PROTOCOL {
            assert_ne!(changed(name), *mod_api::wire::LAYOUT, "{name}");
        }
        let older = guest_with_exports(changed("HOST_RELEASE"), "i64.const 0", "");
        assert!(matches!(
            load(&[("test", &older)]).err().unwrap(),
            Refusal::Layout { .. }
        ));
    })
}

/// A shared std holding another number of group-state words than the game's is refused.
#[test]
fn a_std_with_another_group_state_is_refused() {
    crate::test_stack::on_guest_stack(|| {
        // A refused std's constructor traps: the refusal must come before it runs.
        let std = |ctor: &str, words: &str| {
            wat::parse_str(format!(
                r#"(module
              (@custom "dylink.0" "\01\04\00\00\00\00")
              (import "env" "memory" (memory 1))
              (global (export "horizon_group_state") i32 (i32.const 0))
              (func (export "__wasm_call_ctors") {ctor})
              {words})"#
            ))
            .unwrap()
        };
        let words = |count: usize| {
            format!(r#"(func (export "horizon_group_words") (result i32) i32.const {count})"#)
        };
        let mod_ = member(&[], &[], "unreachable");
        let refused = |std: &[u8]| match load(&[("libstd.so", std), ("test", &mod_)]) {
            Err(Refusal::Runtime(why)) => why,
            Err(other) => panic!("{other:?}"),
            Ok(_) => panic!("loaded"),
        };
        let right = mod_api::wire::GROUP_WORDS;
        let stores = "i32.const 0 i32.const 7 i32.store";
        assert!(load(&[("libstd.so", &std(stores, &words(right))), ("test", &mod_)]).is_ok());
        assert!(
            refused(&std("unreachable", &words(right + 1)))
                .contains(&format!("holds {} group-state words", right + 1))
        );
        assert!(refused(&std("unreachable", "")).contains("doesn't say how much group state"));
    })
}

/// The hashes of these calls in the SDK published from c666da0ce8, read from its `wire_layouts`:
/// the wasm mods built with it still find them, though the Rust names of the two hooks went back
/// to their older forms and `PlacementContext` got its older fields again.
#[test]
fn the_published_sdks_hooks_and_placement_keep_their_wire_identity() {
    let calls = mod_api::call_layouts_before_codecs();
    for (key, layout, export) in [
        ("BlockPart::neighbor_changed", 0xdb48_5b3c_1168_e93d, true),
        ("ItemPart::use_animation", 0x285b_ad01_98ca_4668, true),
        (
            "BlockPart::state_for_placement",
            0x1551_b7c1_0039_9a4d,
            true,
        ),
        ("ItemPart::placement_context", 0x0eed_42b1_e89c_a2c2, true),
        (
            "BackendMut::level_state_for_placement",
            0x5747_6964_ea68_50fe,
            false,
        ),
    ] {
        assert!(calls.contains(&(key, layout, export)), "{key}");
    }
    // The wider hook answers under the published name, the older form under one of its own.
    let id = crate::boundary::export_id;
    assert_ne!(
        id("BlockPart", "neighbor_changed_v2"),
        id("BlockPart", "neighbor_changed")
    );
    use mod_api::HookId;
    for (sent, hook) in [
        ("neighbor_changed", HookId::NeighborChangedV2),
        ("neighbor_changed_v1", HookId::NeighborChanged),
        ("use_animation", HookId::UseAnimationV2),
        ("use_animation_v1", HookId::UseAnimation),
    ] {
        assert_eq!(
            crate::boundary::hook_id(sent).map(|id| id as usize),
            Some(hook as usize)
        );
    }
}

/// Craftorio Idols 0.4.0 was built between the revision 2 hook changes and #21367.
#[test]
fn the_misc_only_declaration_loads_with_the_newer_hooks() {
    crate::test_stack::on_guest_stack(|| {
        let name = import(("Registrar", "declare_general_entity"));
        let guest = |hash| {
            member_of(
                0xffd4_4b2f_4c3e_f9db,
                &[name],
                &[
                    ("Registrar::declare_general_entity".into(), hash, false),
                    ("Hooks::living_breathe".into(), 0x5f92_c954_2c06_f4e9, true),
                    (
                        "Hooks::server_list_ping".into(),
                        0xe916_0229_daa1_3009,
                        true,
                    ),
                    ("Hooks::subscribed".into(), 0x6e6a_0f5e_2ee5_0088, true),
                    ("Hooks::panel_event".into(), 0x7903_ceec_6f66_e153, true),
                ],
                "unreachable",
            )
        };
        let misc = 0x2b1a_4675_fb32_b762;
        let mods = load(&[("test", &guest(misc))]).unwrap();
        assert_eq!(mods[0].wire_revision(), 2);
        assert!(matches!(
            load(&[("test", &guest(misc ^ 1))]),
            Err(Refusal::Call { changed: true, .. })
        ));
    })
}
