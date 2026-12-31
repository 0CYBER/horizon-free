use super::*;
use crate::internals::signatures::TypeUses;
use quote::quote;

#[test]
fn signatures_keep_field_and_variant_configuration() {
    let fixture = Fixture::new(
        r#"
struct Game {
#[cfg(windows)] #[cfg_attr(unix, cfg(feature = "extra"))] #[doc = "hidden"] #[serde(default)] windows: u32,
#[cfg(test)] test_field: u32,
}
enum Choice {
#[cfg(windows)] #[doc = "hidden"] #[serde(rename = "x")] Windows,
#[cfg(test)] Test,
}
union Value { #[cfg(windows)] windows: u32, #[cfg(test)] test_field: u32 }
"#,
    );
    let entries = widen_with(&fixture.0, &[]).unwrap().entries;
    let signature = |name: &str| {
        &entries
            .iter()
            .find(|e| e.path == format!("horizon_client::game::{name}"))
            .unwrap()
            .signature
    };
    assert!(signature("Game").contains("cfg_attr"));
    for name in ["Game", "Choice", "Value"] {
        let signature = signature(name);
        assert!(signature.contains("cfg (windows)"), "{signature}");
        assert!(
            !signature.contains("test_field") && !signature.contains("Test"),
            "{signature}"
        );
        assert!(
            !signature.contains("doc") && !signature.contains("serde"),
            "{signature}"
        );
    }
}

#[test]
fn ordinary_entry_resolves_glob_and_std_imports() {
    let fixture = shapes_fixture(
        "use horizon_items::kinds::*; use std::cell::Cell; struct Game { kind: Kind, cell: Cell<u32> }\n",
    );
    let entries = widen_with(&fixture.0, &[]).unwrap().entries;
    let game = entries
        .iter()
        .find(|e| e.path == "horizon_client::game::Game")
        .unwrap();
    assert!(!game.shape_only);
    assert_eq!(game.refs["Kind"], "horizon_items::kinds::Kind");
    assert_eq!(game.refs["Cell"], "std::cell::Cell");
}

#[test]
fn imports_of_crossing_foreign_types_resolve_and_the_rest_of_their_crate_does_not() {
    let fixture = shapes_fixture(
        "use winit::keyboard::KeyCode; use winit::event::ElementState as State; use winit::window::Window;\nstruct Game { key: KeyCode, state: State, window: Window }\n",
    );
    let entries = widen_with(&fixture.0, &[]).unwrap().entries;
    let game = entries
        .iter()
        .find(|e| e.path == "horizon_client::game::Game")
        .unwrap();
    assert_eq!(game.refs["KeyCode"], "winit::keyboard::KeyCode");
    assert_eq!(game.refs["State"], "winit::event::ElementState");
    assert!(!game.refs.contains_key("Window"));
}

#[test]
fn reachable_lower_shapes_are_transitive_and_widened_for_the_wasm_table() {
    let fixture = shapes_fixture(
        "use std::time::Duration; struct Game { stack: horizon_items::ItemStack, external: Duration }\n",
    );
    let result = widen_with(&fixture.0, &[]).unwrap();
    let shapes: Vec<_> = result
        .entries
        .iter()
        .filter(|entry| entry.shape_only)
        .collect();
    assert_eq!(
        shapes
            .iter()
            .map(|entry| entry.path.as_str())
            .collect::<Vec<_>>(),
        [
            "horizon_items::item_stack::ItemStack",
            "horizon_items::kinds::Kind"
        ]
    );
    assert_eq!(shapes[0].kind, "struct");
    assert_eq!(shapes[0].signature, "struct ItemStack { kind : StackKind }");
    assert_eq!(
        shapes[0].refs,
        BTreeMap::from([("StackKind".into(), "horizon_items::kinds::Kind".into())])
    );
    assert_eq!(shapes[1].kind, "enum");
    assert_eq!(shapes[1].signature, "enum Kind { Empty , Count (u32) }");
    assert_eq!(shapes[1].cfg, "feature = \"extra\"");
    assert!(
        result
            .entries
            .iter()
            .all(|entry| !entry.path.starts_with("std::"))
    );
    let external = result
        .entries
        .iter()
        .find(|entry| entry.path == "horizon_client::game::Game::external")
        .unwrap();
    assert_eq!(external.refs["Duration"], "std::time::Duration");
    // Each shape's module path, item and fields are public in the staged copy, and listed as
    // nothing more than the one shape entry.
    let source = |path: &str| {
        fs::read_to_string(fixture.0.join("crates/horizon-items/src").join(path)).unwrap()
    };
    assert!(source("items.rs").starts_with("pub mod item_stack; pub mod kinds;"));
    assert!(
        source("item_stack.rs")
            .contains("pub struct ItemStack { #[allow(dead_code)] pub kind: StackKind }")
    );
    assert!(source("kinds.rs").contains("pub enum Kind"));
    assert!(
        result
            .entries
            .iter()
            .all(|entry| !entry.path.starts_with("horizon_items::") || entry.shape_only)
    );
    assert_eq!(result.files, 5);
    let again = widen_with(&fixture.0, &[]).unwrap();
    assert_eq!(result.entries, again.entries);
    assert!(again.changed.is_empty());
}

#[test]
fn macro_generated_types_widen_only_in_expansions() {
    let fixture = shapes_fixture(
        "macro_rules! types { () => { enum Hidden { Value } pub(crate) struct Restricted; pub struct Public; }; } types!(); fn value() -> Hidden { Hidden::Value }\n",
    );
    widen_with(&fixture.0, &[]).unwrap();
    let staged = fixture.game();
    assert!(staged.contains("pub enum Hidden"), "{staged}");
    assert!(staged.contains("pub struct Restricted"), "{staged}");
    assert!(staged.contains("pub struct Public"), "{staged}");
    assert!(!staged.contains("pub pub"), "{staged}");
    syn::parse_file(&staged).unwrap();
}

#[test]
fn included_layouts_and_methods_keep_their_module_and_edit_their_own_files() {
    let fixture = shapes_fixture("");
    fixture.put(
        "crates/horizon-mod-api-gen/internals.txt",
        "horizon_items::item_stack::ItemStack::count\n",
    );
    fixture.put(
        "crates/horizon-items/src/item_stack.rs",
        r#"struct ItemStack { cache: Cache }
include!("stack/methods.rs");
#[cfg(test)] include!("test_only.rs");"#,
    );
    let methods = "crates/horizon-items/src/stack/methods.rs";
    let cache = "crates/horizon-items/src/stack/cache.rs";
    fixture.put(
        methods,
        r#"include!("cache.rs");
impl ItemStack { fn count(&self) -> u8 { self.cache.count } }"#,
    );
    fixture.put(cache, "struct Cache { count: u8 }");
    let listed = catalog(&fixture.0).unwrap();
    let staged = widen(&fixture.0).unwrap();
    assert_eq!(listed, staged.entries);
    let shape = listed
        .iter()
        .find(|e| e.path == "horizon_items::item_stack::Cache")
        .unwrap();
    assert!(shape.shape_only);
    assert_eq!(shape.opaque_reason, None);
    assert!(
        listed
            .iter()
            .any(|e| e.path == "horizon_items::item_stack::ItemStack::count" && e.kind == "method")
    );
    assert_eq!(
        fs::read_to_string(fixture.0.join(cache)).unwrap(),
        "pub struct Cache { pub count: u8 }"
    );
    assert!(
        fs::read_to_string(fixture.0.join(methods))
            .unwrap()
            .contains("pub fn count")
    );
}

#[test]
fn reachable_layout_inherits_its_include_condition() {
    let fixture = shapes_fixture("struct Game { stack: horizon_items::ItemStack }");
    fixture.put(
        "crates/horizon-items/src/item_stack.rs",
        r#"#[cfg(unix)] include!("stack.rs");"#,
    );
    fixture.put("crates/horizon-items/src/stack.rs", "struct ItemStack;");
    let entries = widen_with(&fixture.0, &[]).unwrap().entries;
    let conditions: Vec<_> = entries
        .iter()
        .filter(|entry| entry.path == "horizon_items::item_stack::ItemStack")
        .map(|entry| entry.cfg.as_str())
        .collect();
    assert_eq!(conditions, ["unix"]);
}

#[test]
fn explicit_item_widens_each_alternative_declaration() {
    let fixture = shapes_fixture("");
    fixture.put(
        "crates/horizon-items/src/item_stack.rs",
        r#"#[cfg(unix)] include!("unix.rs");
#[cfg(windows)] include!("windows.rs");"#,
    );
    for name in ["unix", "windows"] {
        fixture.put(
            &format!("crates/horizon-items/src/{name}.rs"),
            "struct ItemStack;",
        );
    }
    widen_with(
        &fixture.0,
        &[(
            "internals.txt",
            "horizon_items::item_stack::ItemStack\n".into(),
        )],
    )
    .unwrap();
    for name in ["unix", "windows"] {
        assert_eq!(
            fs::read_to_string(
                fixture
                    .0
                    .join(format!("crates/horizon-items/src/{name}.rs"))
            )
            .unwrap(),
            "pub struct ItemStack;"
        );
    }
}

#[test]
fn explicitly_listed_lower_layouts_are_widened() {
    let fixture = shapes_fixture("struct Game {}\n");
    fixture.put(
        "crates/horizon-items/src/item_stack.rs",
        "pub(crate) struct ItemStack { count: u8 }\n",
    );
    let result = widen_with(
        &fixture.0,
        &[(
            "internals.txt",
            "horizon_items::item_stack::ItemStack\n".into(),
        )],
    )
    .unwrap();
    let path = "horizon_items::item_stack::ItemStack";
    let entry = result
        .entries
        .iter()
        .find(|entry| entry.path == path)
        .unwrap();
    assert!(!entry.shape_only);
    assert_eq!(entry.opaque_reason, None);
    let text =
        fs::read_to_string(fixture.0.join("crates/horizon-items/src/item_stack.rs")).unwrap();
    assert!(
        text.contains("pub struct ItemStack { pub count: u8 }"),
        "{text}"
    );
}

#[test]
fn shapes_from_optional_or_transitive_dependencies_stay_opaque() {
    for dependencies in [
        "horizon-items = { path = '../horizon-items', optional = true }",
        "",
    ] {
        let fixture = shapes_fixture("struct Game { stack: horizon_items::ItemStack }\n");
        fixture.put(
            "crates/horizon-client/Cargo.toml",
            &format!("[package]\nname = 'horizon-client'\n[dependencies]\n{dependencies}\n"),
        );
        let widened = widen_with(&fixture.0, &[]).unwrap();
        let stack = widened
            .entries
            .iter()
            .find(|entry| entry.path == "horizon_items::item_stack::ItemStack")
            .unwrap();
        assert_eq!(
            stack.opaque_reason,
            Some("not an unconditional game dependency")
        );
        let source =
            fs::read_to_string(fixture.0.join("crates/horizon-items/src/item_stack.rs")).unwrap();
        assert!(source.contains("pub(crate) struct ItemStack"));
    }
}

#[test]
fn a_list_read_side_by_side_is_the_one_staging_makes() {
    let fixture = shapes_fixture(
        "mod feature; use horizon_items::ItemStack; type Held = ItemStack; struct Game { held: Held, #[cfg(unix)] raw: ItemStack }",
    );
    fixture.put(
        "crates/horizon-client/src/game/feature.rs",
        "use super::Game; impl Game { fn act(&self) { helper() } }\nfn helper() {}\n#[cfg(test)]\nmod tests { fn hidden() {} }\n",
    );
    fixture.put(
        "crates/horizon-mod-api-gen/internals.txt",
        "horizon_items::kinds::Kind\n",
    );
    let listed = catalog(&fixture.0).unwrap();
    assert!(listed.iter().any(|entry| entry.shape_only));
    assert!(!listed.iter().any(|entry| entry.path.contains("hidden")));
    assert_eq!(listed, widen(&fixture.0).unwrap().entries);
}

#[test]
fn an_unwalkable_shape_stays_opaque_instead_of_failing_staging() {
    let fixture = shapes_fixture("");
    let mut pass = Pass::default();
    pass.entry(
        "horizon_items::missing",
        "horizon_items::missing::Stack",
        "struct",
        &[],
        quote!(
            struct Stack {
                count: u8,
            }
        ),
        TypeUses::default(),
    );
    pass.entries.values_mut().next().unwrap().shape_only = true;
    pass.shapes(&fixture.0).unwrap();
    let widened = pass.finish().unwrap();
    assert_eq!(
        widened.entries[0].opaque_reason,
        Some("shape module walk failed")
    );
}

#[test]
fn non_exhaustive_stays_in_layout_signatures() {
    let fixture = Fixture::new(
        "#[non_exhaustive] #[derive(Clone)] struct Open { value: u8 }\nenum Cases { #[non_exhaustive] One { value: u8 } }\n",
    );
    let entries = widen_with(&fixture.0, &[]).unwrap().entries;
    let signature = |name: &str| {
        entries
            .iter()
            .find(|e| e.path == format!("horizon_client::game::{name}"))
            .unwrap()
            .signature
            .clone()
    };
    assert_eq!(
        signature("Open"),
        "# [non_exhaustive] struct Open { value : u8 }"
    );
    assert_eq!(
        signature("Cases"),
        "enum Cases { # [non_exhaustive] One { value : u8 } }"
    );
}

#[test]
fn listed_types_are_not_duplicated_and_shape_hashes_match_exposed_types() {
    let game = "struct Game { stack: horizon_items::ItemStack }\n";
    let fixture = shapes_fixture(game);
    let shapes = widen_with(&fixture.0, &[]).unwrap();
    let listed = widen_with(
        &shapes_fixture(game).0,
        &[(
            "internals.txt",
            "horizon_items::item_stack::ItemStack\nhorizon_items::kinds::Kind\n".into(),
        )],
    )
    .unwrap();
    for shape in shapes.entries.iter().filter(|entry| entry.shape_only) {
        let entries: Vec<_> = listed
            .entries
            .iter()
            .filter(|entry| entry.path == shape.path)
            .collect();
        assert_eq!(entries.len(), 1);
        assert!(!entries[0].shape_only);
        assert_eq!(entries[0].signature, shape.signature);
        assert_eq!(entries[0].hash, shape.hash);
        assert_eq!(entries[0].cfg, shape.cfg);
    }
}

#[test]
fn resolution_uses_lexical_items_imports_reexports_and_the_crate_root() {
    let fixture = shapes_fixture(
        r#"use horizon_items::ItemStack as RootStack;
struct Game;
mod nested {
use super::RootStack;
use horizon_items::kinds::*;
fn take(_: Option<RootStack>, _: Kind) -> horizon_items::ItemStack { loop {} }
}
mod shadow {
struct RootStack;
fn take(_: RootStack) {}
}
mod root_lookup { fn take(_: RootStack, _: RootOnly) {} }
"#,
    );
    fixture.put(
        "crates/horizon-client/src/lib.rs",
        "pub use horizon_items::ItemStack as RootOnly; mod game; mod entry;\n",
    );
    let entries = widen_with(&fixture.0, &[]).unwrap().entries;
    let find = |path: &str| {
        entries
            .iter()
            .find(|entry| entry.path == format!("horizon_client::game::{path}"))
            .unwrap()
    };
    assert_eq!(
        find("nested::take").refs["RootStack"],
        "horizon_items::item_stack::ItemStack"
    );
    assert_eq!(
        find("nested::take").refs["Kind"],
        "horizon_items::kinds::Kind"
    );
    assert!(find("shadow::take").refs.is_empty());
    // An enclosing module's imports are not inherited. Rust only falls back to the crate root.
    assert_eq!(
        find("root_lookup::take").refs,
        BTreeMap::from([(
            "RootOnly".into(),
            "horizon_items::item_stack::ItemStack".into()
        )])
    );
    let json = serde_json::to_value(find("shadow::RootStack")).unwrap();
    assert!(json.get("shape_only").is_none());
    assert!(json.get("refs").is_none());
}

#[test]
fn cyclic_shapes_keep_distinct_imports_and_skip_generic_parameters() {
    let fixture =
        shapes_fixture("struct Game<T> { stack: ::horizon_items::ItemStack, marker: T }\n");
    fixture.put(
        "crates/horizon-client/src/lib.rs",
        "pub use horizon_items::Ignored as T; mod game; mod entry;\n",
    );
    fixture.put(
        "crates/horizon-items/src/items.rs",
        r#"pub mod item_stack;
pub use item_stack::ItemStack;
pub struct Ignored;
#[cfg(feature = "shapes")]
pub mod first {
use crate::item::item_stack::ItemStack;
pub enum Kind { Stack(Box<ItemStack>) }
}
pub mod second { pub enum Kind { Empty } }
"#,
    );
    fixture.put(
        "crates/horizon-items/src/item_stack.rs",
        r#"use crate::{first::Kind as First, second::{self, Kind as Second}};
pub struct ItemStack { a: First, b: Second, c: second::Kind }
"#,
    );
    let entries = widen_with(&fixture.0, &[]).unwrap().entries;
    assert!(!entries.iter().any(|entry| entry.path.ends_with("Ignored")));
    let shapes: Vec<_> = entries.iter().filter(|entry| entry.shape_only).collect();
    assert_eq!(shapes.len(), 3);
    let stack = shapes
        .iter()
        .find(|entry| entry.path.ends_with("ItemStack"))
        .unwrap();
    assert_eq!(
        stack.refs,
        BTreeMap::from([
            ("First".into(), "horizon_items::first::Kind".into()),
            ("Second".into(), "horizon_items::second::Kind".into()),
            ("second::Kind".into(), "horizon_items::second::Kind".into()),
        ])
    );
    let first = shapes
        .iter()
        .find(|entry| entry.path == "horizon_items::first::Kind")
        .unwrap();
    assert_eq!(first.cfg, "feature = \"shapes\"");
    let listed = widen_with(
        &fixture.0,
        &[("internals.txt", "horizon_items::first::Kind".into())],
    )
    .unwrap()
    .entries;
    let declared = listed
        .iter()
        .find(|entry| entry.path == first.path)
        .unwrap();
    assert!(!declared.shape_only);
    assert_eq!(declared.cfg, first.cfg);
    assert_eq!(declared.hash, first.hash);
}

#[test]
fn conditional_layouts_remain_unwalkable_after_staging() {
    let fixture = Fixture::new(
        "struct Guarded { #[cfg(feature = \"audio\")] sound: u8 }\nenum Cases { #[cfg_attr(feature = \"audio\", cfg(unix))] Audio, Normal }\n",
    );
    let widened = widen_with(&fixture.0, &[]).unwrap();
    // Opacity is decided by the crossing rule, not the source collector. Check
    // the staged signatures too: widening must not discard conditional members.
    for entries in [
        widened.entries,
        collect(&fixture.0, &[], Pass::default())
            .unwrap()
            .entries
            .into_values()
            .collect(),
    ] {
        let rule = crate::crossing::Rule::new(&entries);
        for name in ["Guarded", "Cases"] {
            let ty = syn::parse_str(name).unwrap();
            let shape = rule.shape("horizon_client::game", None, &ty);
            assert!(matches!(shape, crate::crossing::Shape::Named(..)));
            assert_eq!(
                rule.crossing_of(&shape),
                crate::crossing::Crossing::Opaque,
                "{name}"
            );
        }
    }
}

#[test]
fn widens_items_without_touching_uses_trait_impls_or_local_items() {
    let fixture = Fixture::new(
        r#"use std::fmt;
pub(crate) struct Game<'a> { world: u32, marker: &'a str }
struct Tuple(#[allow(dead_code)] u8, pub(crate) u16);
enum Kind { Named { value: u8 }, Tuple(u16) }
union Bits { byte: u8, word: u32 }
const LIMIT: u32 = 4;
const _: () = assert!(LIMIT == 4);
static COUNT: u32 = 0;
type Alias = u32;
trait Trait { fn call(&self); }
impl<'a> Game<'a> {
const SIZE: u32 = 4;
#[inline] pub(super) async fn call(&self) { struct Local; }
#[cfg(test)] fn test_method() {}
}
impl Trait for Game<'_> { fn call(&self) {} }
macro_rules! untouched { () => { struct MacroItem; } }
#[cfg(test)] mod tests { struct Private; }
#[cfg(test)] struct TestItem;
#[test] fn test_function() {}
#[bench] fn bench_function() {}
mod inline { struct Inner; }
// café: span columns after non-ASCII text are character-based.
const LABEL: &str = "é"; struct AfterUnicode;
"#,
    );
    let result = widen_with(&fixture.0, &[]).unwrap();
    let source = fixture.game();
    for expected in [
        "pub struct Game",
        "pub world: u32",
        "pub marker:",
        "pub struct Tuple(#[allow(dead_code)] pub u8, pub u16)",
        "pub enum Kind { Named { value: u8 }, Tuple(u16) }",
        "pub union Bits { pub byte: u8, pub word: u32 }",
        "pub const LIMIT",
        "pub static COUNT",
        "pub type Alias",
        "pub trait Trait",
        "pub const SIZE",
        "pub async fn call",
        "pub mod inline { pub struct Inner; }",
        "pub struct AfterUnicode;",
    ] {
        assert!(
            source.contains(expected),
            "missing {expected:?} in {source}"
        );
    }
    assert!(!source.contains("pub const _:"));
    for unchanged in [
        "const _: () = assert!(LIMIT == 4);",
        "use std::fmt;",
        "struct Local;",
        "#[cfg(test)] fn test_method() {}",
        "impl Trait for Game<'_> { fn call(&self) {} }",
        "macro_rules! untouched { () => { pub struct MacroItem; } }",
        "#[cfg(test)] mod tests { struct Private; }",
        "#[cfg(test)] struct TestItem;",
        "#[test] fn test_function() {}",
        "#[bench] fn bench_function() {}",
    ] {
        assert!(source.contains(unchanged), "changed {unchanged:?}");
    }
    syn::parse_file(&source).unwrap();
    let field = result
        .entries
        .iter()
        .find(|entry| entry.path == "horizon_client::game::Game<'_>::world")
        .unwrap();
    assert_eq!(field.signature, "u32");
    assert_eq!(field.hash, "d7649d428b9ff33d");
    assert!(
        result
            .entries
            .iter()
            .any(|entry| entry.path == "horizon_client::game::Game<'_>::call")
    );
    assert!(
        !result
            .entries
            .iter()
            .any(|entry| entry.path.contains("TestItem")
                || entry.path.contains("Local")
                || entry.path.ends_with("test_function")
                || entry.path.ends_with("bench_function")
                || entry.path.ends_with("::_"))
    );
}
