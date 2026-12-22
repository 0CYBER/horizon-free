use super::*;

fn entry(source: &str) -> Entry {
    let method: syn::TraitItemFn = syn::parse_str(source).unwrap();
    Entry {
        name: method.sig.ident.to_string(),
        sig: method.sig,
        attrs: method.attrs,
    }
}

fn handles(source: &str) -> BTreeMap<String, String> {
    api_types(source).unwrap().handles
}

#[test]
fn immutable_result_arguments_refuse_conversion_with_a_typed_error() {
    let method = entry(
        "fn read(&self, ingredient: &Ingredient) -> Result<Arc<[ItemKey]>, IngredientKeysError>;",
    );
    let (setup, _, checked_write) = boundary_arguments(&method.sig, "read", false).unwrap();
    assert!(!checked_write);
    assert!(setup.contains("return Err(mod_api::NoBackend::no_backend())"));
    assert!(!setup.contains("Default::default()"));
}

#[test]
fn borrowed_stacks_are_read_without_write_validation_outside_checked_writes() {
    let read = entry("fn item_resource_damageable(&self, stack: &ItemStack) -> bool;");
    let (setup, args, checked_write) = boundary_arguments(&read.sig, "read", false).unwrap();
    assert!(!checked_write);
    assert!(setup.contains("crate::game::api_values::stack_value(stack)"));
    assert!(!setup.contains("try_into_engine"));
    assert_eq!(args, "&stack");
    let write = entry(
        "fn living_apply_consume_effect(&mut self, stack: &ItemStack) -> Result<bool, StackWriteError>;",
    );
    let (setup, _, checked_write) = boundary_arguments(&write.sig, "write", false).unwrap();
    assert!(checked_write);
    assert!(setup.contains("stack.try_into_engine(self.items())?"));
    let owned = entry("fn drop_at(&mut self, stack: ItemStack) -> bool;");
    let (setup, _, _) = boundary_arguments(&owned.sig, "owned", false).unwrap();
    assert!(setup.contains("stack.try_into_engine(self.items())"));
}

#[test]
fn the_client_entity_methods_are_player_handle_methods() {
    let handles = handles("pub struct PlayerRef;");
    for (source, short) in [
        (
            "fn player_spawn_client_entity(&mut self, viewer: PlayerRef, spec: ClientEntitySpec) -> Result<i32, ClientEntityRefusal>;",
            "spawn_client_entity",
        ),
        (
            "fn player_move_client_entity(&mut self, viewer: PlayerRef, id: i32, position: [f64; 3], yaw: f32, pitch: f32) -> Result<(), ClientEntityRefusal>;",
            "move_client_entity",
        ),
        (
            "fn player_remove_client_entity(&mut self, viewer: PlayerRef, id: i32) -> Result<(), ClientEntityRefusal>;",
            "remove_client_entity",
        ),
    ] {
        let (handle, code) = handle_method(&entry(source), Tier::BackendMut, &handles)
            .unwrap()
            .unwrap_or_else(|| panic!("{short} is not a handle method"));
        assert_eq!(handle, "PlayerRef");
        assert!(code.contains(&format!(
            "pub fn {short} (self , host : & mut dyn ServerHost"
        )));
    }
    // The old names carried no handle prefix, so no method was generated for them.
    let old = entry(
        "fn client_entity_spawn(&mut self, viewer: PlayerRef, spec: ClientEntitySpec) -> Result<i32, ClientEntityRefusal>;",
    );
    assert!(
        handle_method(&old, Tier::BackendMut, &handles)
            .unwrap()
            .is_none()
    );
}

#[test]
fn the_npc_viewer_methods_are_handle_methods() {
    let handles = handles("pub struct EntityRef; pub struct PlayerRef;");
    for (source, handle, short) in [
        (
            "fn player_set_client_entity_equipment(&mut self, viewer: PlayerRef, id: i32, slots: Vec<EquipmentSlot>, stacks: Vec<Option<ItemStack>>) -> Result<(), ClientEntityRefusal>;",
            "PlayerRef",
            "set_client_entity_equipment",
        ),
        (
            "fn entity_set_rotation_for(&mut self, entity: EntityRef, viewer: PlayerRef, yaw: f32, pitch: f32, head_yaw: f32) -> bool;",
            "EntityRef",
            "set_rotation_for",
        ),
        (
            "fn entity_launch_fishing_hook(&mut self, entity: EntityRef, velocity: [f64; 3]) -> Option<i32>;",
            "EntityRef",
            "launch_fishing_hook",
        ),
        (
            "fn entity_reel_in_fishing_hook(&mut self, entity: EntityRef) -> bool;",
            "EntityRef",
            "reel_in_fishing_hook",
        ),
        (
            "fn player_open_mount_inventory(&mut self, player: PlayerRef, entity: EntityRef) -> bool;",
            "PlayerRef",
            "open_mount_inventory",
        ),
    ] {
        let (found, code) = handle_method(&entry(source), Tier::BackendMut, &handles)
            .unwrap()
            .unwrap_or_else(|| panic!("{short} is not a handle method"));
        assert_eq!(found, handle, "{short}");
        assert!(
            code.contains(&format!(
                "pub fn {short} (self , host : & mut dyn ServerHost"
            )),
            "{short}"
        );
    }
}

#[test]
fn a_method_is_a_handles_when_it_takes_one_first_and_is_named_for_it() {
    let handles = handles("pub struct EntityRef; pub struct LevelRef; pub struct BlockKey;");
    let read = entry(
        "/// Where it is.\nfn entity_position(&self, entity: EntityRef, scale: f64) -> Option<[f64; 3]>;",
    );
    let (handle, code) = handle_method(&read, Tier::Backend, &handles)
        .unwrap()
        .unwrap();
    assert_eq!(handle, "EntityRef");
    assert!(code.starts_with("/// Where it is.\n"));
    assert!(code.contains("pub fn position (self , host : & dyn Host , scale : f64)"));
    assert!(code.contains("backend_of(host)?.entity_position(self, scale)"));
    // A client read borrows the client host, a write the mutable one of its side.
    let (_, client) = handle_method(&read, Tier::ClientBackend, &handles)
        .unwrap()
        .unwrap();
    assert!(client.contains("host : & dyn ClientHost"));
    let write = entry("fn level_set(&mut self, level: LevelRef) -> bool;");
    let (_, code) = handle_method(&write, Tier::BackendMut, &handles)
        .unwrap()
        .unwrap();
    assert!(code.contains("host : & mut dyn ServerHost"));
    assert!(
        code.contains(
            "backend_mut_of(host).map(|backend| backend.level_set(self)).unwrap_or(false)"
        )
    );
    let (_, code) = handle_method(&write, Tier::ClientBackendMut, &handles)
        .unwrap()
        .unwrap();
    assert!(code.contains("host : & mut dyn ClientHost"));
    assert!(code.contains("client_backend_mut_of(host)"));
    // A command result refuses with an unsuccessful run and no feedback.
    let command = entry(
        "fn entity_run_command_with_output(&mut self, entity: EntityRef, line: &str, level: PermissionLevel) -> CommandResult;",
    );
    let (handle, code) = handle_method(&command, Tier::BackendMut, &handles)
        .unwrap()
        .unwrap();
    assert_eq!(handle, "EntityRef");
    assert!(code.contains(
        "backend_mut_of(host).map(|backend| backend.entity_run_command_with_output(self, line, level)).unwrap_or_default()"
    ));
    // A `Result` method refuses with its error's `NoBackend` value on a host without a game.
    let tried = entry("fn level_attempt(&mut self, level: LevelRef) -> Result<u8, Refused>;");
    let (_, code) = handle_method(&tried, Tier::BackendMut, &handles)
        .unwrap()
        .unwrap();
    assert!(code.contains(
        "backend_mut_of(host).map_or_else(|| Err(crate::NoBackend::no_backend()), |backend| backend.level_attempt(self))"
    ));
    // A key's name is read with an owned answer.
    let key = entry("fn block_key_id(&self, key: BlockKey) -> String;");
    let (handle, code) = handle_method(&key, Tier::Backend, &handles)
        .unwrap()
        .unwrap();
    assert_eq!(handle, "BlockKey");
    assert!(code.contains("backend_of(host).expect("));
}

#[test]
fn other_methods_are_the_backends_alone_and_a_wrong_shape_is_refused() {
    let handles = handles("pub struct EntityRef; pub struct LevelRef;");
    // Not named for its handle, or not taking one first: a backend method only.
    for source in [
        "fn mob_x(&self, entity: EntityRef) -> Option<()>;",
        "fn entity_x(&self, level: LevelRef) -> Option<()>;",
        "fn entity_x(&self, count: u32) -> Option<()>;",
        "fn entity_x(&self) -> Option<()>;",
    ] {
        assert!(
            handle_method(&entry(source), Tier::BackendMut, &handles)
                .unwrap()
                .is_none(),
            "{source}"
        );
    }
    for (source, tier, error) in [
        (
            "fn entity_type(&self, entity: EntityRef) -> Option<()>;",
            Tier::Backend,
            "not a method name",
        ),
        (
            "fn entity_x(&self, entity: EntityRef);",
            Tier::Backend,
            "returns Option, bool, CommandResult or Result",
        ),
        (
            "fn entity_x(&mut self, entity: EntityRef) -> bool;",
            Tier::Backend,
            "disagree",
        ),
    ] {
        assert!(
            handle_method(&entry(source), tier, &handles)
                .unwrap_err()
                .contains(error),
            "{source}"
        );
    }
}

#[test]
fn public_ref_structs_define_receivers_without_registration() {
    let types = api_types(
        "pub struct BlockEntityRef; pub struct HTTPRequestRef;
             struct HiddenRef; pub(crate) struct InternalRef;
             pub enum EnumRef {} pub type AliasRef = BlockEntityRef; pub struct Plain;",
    )
    .unwrap();
    for (receiver, ty) in [
        ("block_entity", "BlockEntityRef"),
        ("http_request", "HTTPRequestRef"),
    ] {
        let name = format!("{receiver}_kind");
        let method = entry(&format!("fn {name}(&self, value: {ty}) -> Option<()>;"));
        let (handle, code) = handle_method(&method, Tier::Backend, &types.handles)
            .unwrap()
            .unwrap();
        assert_eq!(handle, ty);
        assert!(code.contains(&format!("backend_of(host)?.{name}(self)")));
    }
    let hidden = entry("fn hidden_kind(&self, value: HiddenRef) -> Option<()>;");
    assert!(
        handle_method(&hidden, Tier::Backend, &types.handles)
            .unwrap()
            .is_none()
    );
    assert_eq!(
        api_types("pub struct URLRef; pub struct UrlRef;")
            .err()
            .unwrap(),
        "duplicate handle receiver url",
    );
}

#[test]
fn a_raw_text_argument_reaches_the_game_unconverted() {
    let read = entry("fn read_text(&self, text: &Text) -> Result<Tag, TextFormError>;");
    let (setup, args, _) = boundary_arguments(&read.sig, "read_text", true).unwrap();
    assert!(setup.is_empty());
    assert_eq!(args, "text");
    let (setup, _, _) = boundary_arguments(&read.sig, "read_text", false).unwrap();
    assert!(setup.contains("text.try_into_engine(&())?"));
}

#[test]
fn forward_api_attributes_pass_api_stack_without_calling_items() {
    let dir = std::env::temp_dir().join(format!("horizon_host_forward_api_{}", std::process::id()));
    let host_dir = dir.join(DIRECTORY);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&host_dir).unwrap();
    std::fs::write(
        host_dir.join("items.rs"),
        r#"
            #[horizon_mod_api_macros::host_area]
            pub trait ItemsClientHost {
                #[access(WorldOnly)]
                #[forward_api_inputs]
                #[forward_api_output]
                fn give_stack(&mut self, stack: &ItemStack) -> Result<Option<ItemStack>, CreativeGiveError>;
            }
            "#,
    )
    .unwrap();
    let code = game_forwarders(&dir).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        code.contains("Game::give_stack(self, stack)"),
        "expected direct API forwarding, got:\n{code}"
    );
    assert!(
        !code.contains("try_into_engine("),
        "forwarded API inputs must not call try_into_engine before the game checks availability:\n{code}"
    );
    assert!(
        !code.contains("call_stack_write("),
        "forwarded API output must not wrap in call_stack_write:\n{code}"
    );
}

#[test]
fn text_arguments_refuse_before_even_checked_stack_writes() {
    let text = entry("fn set_text(&mut self, text: &Text) -> Result<(), TextFormError>;");
    let (setup, args, checked) = boundary_arguments(&text.sig, "set_text", false).unwrap();
    assert!(!checked);
    assert!(setup.contains("text.try_into_engine(&())?"));
    assert_eq!(args, "&text");
    let mixed = entry(
        "fn update(&mut self, stack: ItemStack, text: Option<&Text>) -> Result<Text, Refused>;",
    );
    let (setup, args, checked) = boundary_arguments(&mixed.sig, "update", false).unwrap();
    assert!(checked);
    assert!(setup.contains("stack.try_into_engine(self.items())?"));
    assert!(setup.contains("text.try_into_engine(&())?"));
    assert_eq!(args, "stack, text.as_ref()");
    let syn::ReturnType::Type(_, output) = &mixed.sig.output else {
        panic!()
    };
    assert!(text_value(output));
    assert!(!boundary_value(output));
}

#[test]
fn game_provides_every_area_method_explicitly() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    use std::collections::BTreeSet;
    let expected: BTreeSet<_> = load(&root)
        .unwrap()
        .into_iter()
        .flat_map(|area| {
            area.tiers.into_iter().flat_map(move |(tier, entries)| {
                let owner = format!("{}{}", area.camel, tier.suffix());
                entries
                    .into_iter()
                    .map(move |entry| (owner.clone(), entry.name))
            })
        })
        .collect();
    let source = game_forwarders(&root).unwrap();
    let file = syn::parse_file(&source).unwrap();
    let mut actual = BTreeSet::new();
    for item in file.items {
        if let Item::Impl(item) = item {
            assert!(item.attrs.iter().any(|attr| {
                attr.path().is_ident("deny")
                    && attr
                        .parse_args::<syn::Ident>()
                        .is_ok_and(|lint| lint == "unconditional_recursion")
            }));
            // The generator also emits a read-only EquipHost implementation.
            // This assertion covers Game's complete backend surface.
            let syn::Type::Path(receiver) = &*item.self_ty else {
                panic!("expected named host")
            };
            if receiver.path.segments.last().unwrap().ident != "Game" {
                continue;
            }
            let owner = item
                .trait_
                .unwrap()
                .1
                .segments
                .last()
                .unwrap()
                .ident
                .to_string();
            for member in item.items {
                let syn::ImplItem::Fn(method) = member else {
                    panic!("non-method in Game impl")
                };
                let name = method.sig.ident.to_string();
                assert!(actual.insert((owner.clone(), name)));
            }
        }
    }
    assert_eq!(actual, expected, "Game must not inherit an area default");
    // Other area traits must not be in scope. The current impl's own trait is
    // implicitly in scope; deny(unconditional_recursion) rejects that fallback.
    assert!(!source.contains("prelude::*"));
}

#[test]
fn an_area_file_reads_its_tier_traits() {
    let file = syn::parse_str(
        "pub trait ItemsHost { fn a(&self); } pub trait ItemsBackendMut { fn b(&mut self); }",
    )
    .unwrap();
    let tiers = area_tiers("Items", file).unwrap();
    assert_eq!(
        tiers.keys().copied().collect::<Vec<_>>(),
        [Tier::Host, Tier::BackendMut]
    );
    assert_eq!(tiers[&Tier::Host][0].name, "a");
}

#[test]
fn an_unrecognised_area_trait_is_refused() {
    for wrong in [
        "ItemHost",
        "ItemsReadBackend",
        "OtherServerHost",
        "ReviewProbeHosts",
        "Unrelated",
    ] {
        for recognised in ["", "pub trait ItemsHost { fn known(&self); }"] {
            let file = syn::parse_str(&format!(
                "{recognised} pub trait {wrong} {{ fn a(&self) -> &std::path::Path; }}"
            ))
            .unwrap();
            let error = area_tiers("Items", file).err().unwrap();
            assert!(error.contains(wrong), "{error}");
        }
    }
}

#[test]
fn declarations_cannot_hide_in_modules_or_macros() {
    for (kind, source) in [
        (
            "module",
            "pub mod inner { pub trait ItemsHost { fn unsupported(&self) -> &std::path::Path; } }",
        ),
        (
            "macro",
            "macro_rules! hidden { () => { pub trait ItemsHost { fn unsupported(&self) -> &std::path::Path; } }; } hidden!();",
        ),
        (
            "macro",
            "hidden! { pub trait ItemsHost { fn unsupported(&self) -> &std::path::Path; } }",
        ),
    ] {
        let file = syn::parse_file(source).unwrap();
        let error = area_tiers("Items", file).err().unwrap();
        assert!(error.contains(&format!("unsupported {kind}")), "{error}");
        assert!(error.contains("Items"), "{error}");
    }
}

#[test]
fn imports_and_attributes_are_allowed() {
    let file = syn::parse_file(
        "#![allow(unused_variables)] use crate::*; /// An area's methods.\n #[doc(hidden)] pub trait ItemsBackend {}",
    )
    .unwrap();
    let tiers = area_tiers("Items", file).unwrap();
    assert!(tiers.contains_key(&Tier::Backend));
}

#[test]
fn non_host_traits_are_allowed_only_in_their_own_file() {
    for (area, name) in [("Draw", "DrawContext"), ("Services", "Commands")] {
        let file = syn::parse_file(&format!("pub trait {name} {{}}")).unwrap();
        assert!(area_tiers(area, file.clone()).unwrap().is_empty());
        assert!(area_tiers("Items", file).is_err());
    }
}

#[test]
fn every_area_file_of_the_checkout_loads() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let areas = load(&root).unwrap();
    assert!(areas.iter().any(|area| area.stem == "config"));
    assert!(
        areas
            .iter()
            .filter(|area| area.tiers.is_empty())
            .all(|area| matches!(area.stem.as_str(), "draw" | "services"))
    );
}
