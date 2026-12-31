use super::*;
use std::collections::HashMap;
use std::sync::Arc;

fn snbt(s: &str) -> Tag {
    parse_fully(s).unwrap_or_else(|e| panic!("bad snbt {s}: {}", e.message.plain()))
}

fn compound(s: &str) -> Compound {
    match snbt(s) {
        Tag::Compound(c) => c,
        other => panic!("expected compound: {other:?}"),
    }
}

fn test_items() -> Items {
    let common = r#"{
        "minecraft:max_stack_size": 64,
        "minecraft:lore": [],
        "minecraft:enchantments": {},
        "minecraft:repair_cost": 0,
        "minecraft:attribute_modifiers": [],
        "minecraft:rarity": "common",
        "minecraft:tooltip_display": {},
        "minecraft:use_effects": {}
    }"#;
    let with_extra = |extra: &str| {
        let mut base = compound(common);
        for (k, v) in compound(extra) {
            base.insert(k, v);
        }
        base
    };
    let mut defaults: HashMap<String, Compound> = HashMap::new();
    defaults.insert("minecraft:stone".into(), compound(common));
    defaults.insert(
        "minecraft:firework_rocket".into(),
        with_extra(r#"{"minecraft:fireworks": {flight_duration: 1b}}"#),
    );
    defaults.insert(
        "minecraft:diamond_sword".into(),
        with_extra(
            r#"{
                "minecraft:max_stack_size": 1,
                "minecraft:damage": 0,
                "minecraft:max_damage": 1561,
                "minecraft:attribute_modifiers": [
                    {type: "minecraft:attack_damage", id: "minecraft:base_attack_damage", amount: 6.0d, operation: "add_value", slot: "mainhand"}
                ]
            }"#,
        ),
    );
    defaults.insert(
        "minecraft:shulker_box".into(),
        with_extra(r#"{"minecraft:max_stack_size": 1, "minecraft:container": []}"#),
    );
    defaults.insert(
        "minecraft:bundle".into(),
        with_extra(r#"{"minecraft:max_stack_size": 1, "minecraft:bundle_contents": []}"#),
    );
    defaults.insert(
        "minecraft:writable_book".into(),
        with_extra(r#"{"minecraft:max_stack_size": 1, "minecraft:writable_book_content": {}}"#),
    );
    defaults.insert(
        "minecraft:enchanted_book".into(),
        with_extra(r#"{"minecraft:max_stack_size": 1, "minecraft:stored_enchantments": {}}"#),
    );
    defaults.insert(
        "minecraft:music_disc_cat".into(),
        with_extra(
            r#"{"minecraft:max_stack_size": 1, "minecraft:jukebox_playable": "minecraft:cat"}"#,
        ),
    );
    defaults.insert(
        "minecraft:potion".into(),
        with_extra(r#"{"minecraft:max_stack_size": 1, "minecraft:potion_contents": {}}"#),
    );
    let mut items = Items::empty();
    items.component_defaults = Arc::new(defaults);
    items
}

fn stack_with(item: &str, count: u32, patch_snbt: Option<&str>) -> ItemStack {
    let (damage, extra) = match patch_snbt {
        Some(p) => {
            let tag = snbt(p);
            horizon_items::item_data::decode_components_for_item(item, Some(&tag))
        }
        None => (0, None),
    };
    ItemStack {
        stack_id: horizon_core::provenance::StackId::NONE,
        item: Arc::from(item),
        count,
        damage,
        extra,
    }
}

fn pred(components: &str) -> ItemInput {
    ItemInput {
        id: "*".into(),
        tag: false,
        any: true,
        components: Some(components.into()),
    }
}

#[test]
fn reused_tests_follow_each_stack_and_current_item_tags() {
    let mut items = test_items();
    let registries = Registries::default();
    let no_tags = |_: &str, _: &str| Vec::new();
    let plain = stack_with("minecraft:stone", 1, None);
    let pair = stack_with("minecraft:stone", 2, None);
    let patched = stack_with(
        "minecraft:stone",
        2,
        Some(r#"{"minecraft:custom_data":{s:"a,|b",extra:1}}"#),
    );
    let stacks = [&plain, &pair, &patched, &plain];
    for (text, expected) in [
        (
            r#"[count=1|custom_data~{s:"a,|b"},!count=3]"#,
            [true, false, true, true],
        ),
        (
            r#"[count~{min:2},!custom_data]"#,
            [false, true, false, false],
        ),
        (
            r#"[custom_data={s:"a,|b",extra:1}]"#,
            [false, false, true, false],
        ),
        ("[!count=]", [false; 4]),
    ] {
        let input = ItemInput {
            id: "example:rocks".into(),
            tag: true,
            any: false,
            components: Some(text.into()),
        };
        let matcher = StackPredicate::new(&input);
        for present in [true, false, true] {
            items.item_tags.clear();
            if present {
                items
                    .item_tags
                    .insert(input.id.clone(), ["minecraft:stone".to_owned()].into());
            }
            let env = PredicateEnv {
                items: &items,
                registries: &registries,
                tag_lookup: &no_tags,
            };
            let actual = stacks.map(|stack| matcher.matches_in(&env, stack));
            assert_eq!(
                actual,
                if present { expected } else { [false; 4] },
                "{text}"
            );
            assert_eq!(
                actual,
                stacks.map(|stack| stack_matches_in(&env, &input, stack)),
                "{text}"
            );
        }
    }
}

#[test]
fn sub_predicates_on_plain_and_patched_stacks_match_vanilla_26_3() {
    let items = test_items();
    let registries = Registries::default();
    let no_tags = |_: &str, _: &str| Vec::new();
    let env = PredicateEnv {
        items: &items,
        registries: &registries,
        tag_lookup: &no_tags,
    };

    // 1. custom_data~{}: CustomDataPredicate defaults absent component to CustomData.EMPTY.
    let plain_stone = stack_with("minecraft:stone", 1, None);
    assert!(stack_matches_in(
        &env,
        &pred("[minecraft:custom_data~{}]"),
        &plain_stone
    ));
    assert!(stack_matches_in(
        &env,
        &pred(r#"[minecraft:custom_data~"{}"]"#),
        &plain_stone
    ));
    assert!(!stack_matches_in(
        &env,
        &pred("[minecraft:custom_data~{a:1b}]"),
        &plain_stone
    ));
    let tagged_stone = stack_with(
        "minecraft:stone",
        1,
        Some(r#"{"minecraft:custom_data":{a:1b,b:2}}"#),
    );
    assert!(stack_matches_in(
        &env,
        &pred("[minecraft:custom_data~{a:1b}]"),
        &tagged_stone
    ));
    assert!(!stack_matches_in(
        &env,
        &pred("[minecraft:custom_data~{a:1}]"),
        &tagged_stone
    ));

    // 2. enchantments~[] and stored_enchantments~[]: plain stack has prototype enchantments={}.
    assert!(stack_matches_in(
        &env,
        &pred("[minecraft:enchantments~[]]"),
        &plain_stone
    ));
    assert!(!stack_matches_in(
        &env,
        &pred("[minecraft:stored_enchantments~[]]"),
        &plain_stone
    ));
    let plain_ench_book = stack_with("minecraft:enchanted_book", 1, None);
    assert!(stack_matches_in(
        &env,
        &pred("[minecraft:stored_enchantments~[]]"),
        &plain_ench_book
    ));
    let no_ench_stone = stack_with(
        "minecraft:stone",
        1,
        Some(r#"{"!minecraft:enchantments":{}}"#),
    );
    assert!(!stack_matches_in(
        &env,
        &pred("[minecraft:enchantments~[]]"),
        &no_ench_stone
    ));
    let sharp_sword = stack_with(
        "minecraft:diamond_sword",
        1,
        Some(r#"{"minecraft:enchantments":{"minecraft:sharpness":3}}"#),
    );
    assert!(stack_matches_in(
        &env,
        &pred(r#"[minecraft:enchantments~[{enchantments:"minecraft:sharpness",levels:{min:2}}]]"#),
        &sharp_sword
    ));
    assert!(!stack_matches_in(
        &env,
        &pred(r#"[minecraft:enchantments~[{enchantments:"minecraft:sharpness",levels:{min:4}}]]"#),
        &sharp_sword
    ));
    assert!(stack_matches_in(
        &env,
        &pred("[minecraft:enchantments~[{}]]"),
        &sharp_sword
    ));
    assert!(!stack_matches_in(
        &env,
        &pred("[minecraft:enchantments~[{}]]"),
        &plain_stone
    ));

    // 3. damage~: both damage and durability bounds, respecting prototype and !damage removal.
    let plain_sword = stack_with("minecraft:diamond_sword", 1, None);
    assert!(stack_matches_in(
        &env,
        &pred("[minecraft:damage~{damage:0}]"),
        &plain_sword
    ));
    assert!(stack_matches_in(
        &env,
        &pred("[minecraft:damage~{durability:1561}]"),
        &plain_sword
    ));
    assert!(stack_matches_in(
        &env,
        &pred("[minecraft:damage~{durability:{min:1000}}]"),
        &plain_sword
    ));
    assert!(!stack_matches_in(
        &env,
        &pred("[minecraft:damage~{damage:0}]"),
        &plain_stone
    ));
    let worn_sword = stack_with(
        "minecraft:diamond_sword",
        1,
        Some(r#"{"minecraft:damage":100,"minecraft:max_damage":250}"#),
    );
    assert!(stack_matches_in(
        &env,
        &pred("[minecraft:damage~{damage:100,durability:150}]"),
        &worn_sword
    ));
    let no_dmg_sword = stack_with(
        "minecraft:diamond_sword",
        1,
        Some(r#"{"!minecraft:damage":{}}"#),
    );
    assert!(!stack_matches_in(
        &env,
        &pred("[minecraft:damage~{}]"),
        &no_dmg_sword
    ));

    // 4. fireworks~ and firework_explosion~: prototype rocket has flight_duration=1, explosions=[].
    let plain_rocket = stack_with("minecraft:firework_rocket", 1, None);
    assert!(stack_matches_in(
        &env,
        &pred("[minecraft:fireworks~{flight_duration:1}]"),
        &plain_rocket
    ));
    assert!(stack_matches_in(
        &env,
        &pred("[minecraft:fireworks~{explosions:{size:0}}]"),
        &plain_rocket
    ));
    assert!(!stack_matches_in(
        &env,
        &pred("[minecraft:fireworks~{flight_duration:2}]"),
        &plain_rocket
    ));
    let star_rocket = stack_with(
        "minecraft:firework_rocket",
        1,
        Some(
            r#"{"minecraft:fireworks":{flight_duration:2b,explosions:[{shape:"star",has_twinkle:1b}]}}"#,
        ),
    );
    assert!(stack_matches_in(
        &env,
        &pred(
            r#"[minecraft:fireworks~{flight_duration:2,explosions:{contains:[{shape:"star",has_twinkle:true,has_trail:false}]}}]"#
        ),
        &star_rocket
    ));
    let star = stack_with(
        "minecraft:firework_star",
        1,
        Some(r#"{"minecraft:firework_explosion":{shape:"creeper",has_trail:1b}}"#),
    );
    assert!(stack_matches_in(
        &env,
        &pred(
            r#"[minecraft:firework_explosion~{shape:"creeper",has_trail:true,has_twinkle:false}]"#
        ),
        &star
    ));

    // 5. container~ and bundle_contents~: empty prototypes & nested ItemPredicates.
    let plain_shulker = stack_with("minecraft:shulker_box", 1, None);
    assert!(stack_matches_in(
        &env,
        &pred("[minecraft:container~{items:{size:0}}]"),
        &plain_shulker
    ));
    assert!(!stack_matches_in(
        &env,
        &pred("[minecraft:container~{items:{size:{min:1}}}]"),
        &plain_shulker
    ));
    assert!(!stack_matches_in(
        &env,
        &pred("[minecraft:container~{items:{size:0}}]"),
        &plain_stone
    ));
    let filled_shulker = stack_with(
        "minecraft:shulker_box",
        1,
        Some(r#"{"minecraft:container":[{slot:0,item:{id:"minecraft:stone",count:3}}]}"#),
    );
    assert!(stack_matches_in(
        &env,
        &pred(
            r#"[minecraft:container~{items:{size:1,contains:[{items:"minecraft:stone",count:3}]}}]"#
        ),
        &filled_shulker
    ));
    let filled_bundle = stack_with(
        "minecraft:bundle",
        1,
        Some(r#"{"minecraft:bundle_contents":[{id:"minecraft:stone",count:2}]}"#),
    );
    assert!(stack_matches_in(
        &env,
        &pred(
            r#"[minecraft:bundle_contents~{items:{count:[{test:{items:"minecraft:stone"},count:1}]}}]"#
        ),
        &filled_bundle
    ));

    // 6. attribute_modifiers~: plain stacks have prototype []; diamond_sword has attack_damage.
    assert!(stack_matches_in(
        &env,
        &pred("[minecraft:attribute_modifiers~{modifiers:{size:0}}]"),
        &plain_stone
    ));
    assert!(stack_matches_in(
        &env,
        &pred(
            r#"[minecraft:attribute_modifiers~{modifiers:{size:{min:1},contains:[{attribute:"minecraft:attack_damage",amount:6.0d,operation:"add_value",slot:"mainhand"}]}}]"#
        ),
        &plain_sword
    ));

    // 7. writable_book_content~ and written_book_content~.
    let plain_book = stack_with("minecraft:writable_book", 1, None);
    assert!(stack_matches_in(
        &env,
        &pred("[minecraft:writable_book_content~{pages:{size:0}}]"),
        &plain_book
    ));
    let draft_book = stack_with(
        "minecraft:writable_book",
        1,
        Some(r#"{"minecraft:writable_book_content":{pages:["hello"]}}"#),
    );
    assert!(stack_matches_in(
        &env,
        &pred(r#"[minecraft:writable_book_content~{pages:{contains:["hello"]}}]"#),
        &draft_book
    ));
    let written = stack_with(
        "minecraft:written_book",
        1,
        Some(
            r#"{"minecraft:written_book_content":{title:"Tales",author:"Alex",pages:["Page 1"]}}"#,
        ),
    );
    assert!(stack_matches_in(
        &env,
        &pred(
            r#"[minecraft:written_book_content~{author:"Alex",title:"Tales",generation:0,resolved:false,pages:{contains:["Page 1"]}}]"#
        ),
        &written
    ));

    // 8. potion_contents~ (26.3 `{potions, effects}`), trim~, jukebox_playable~, villager/variant~.
    let swift_potion = stack_with(
        "minecraft:potion",
        1,
        Some(r#"{"minecraft:potion_contents":{potion:"minecraft:swiftness"}}"#),
    );
    assert!(stack_matches_in(
        &env,
        &pred(
            r#"[minecraft:potion_contents~{potions:"minecraft:swiftness",effects:{contains:[{"minecraft:speed":{amplifier:0}}]}}]"#
        ),
        &swift_potion
    ));
    let trimmed = stack_with(
        "minecraft:diamond_sword",
        1,
        Some(r#"{"minecraft:trim":{material:"minecraft:iron",pattern:"minecraft:coast"}}"#),
    );
    assert!(stack_matches_in(
        &env,
        &pred(r#"[minecraft:trim~{material:"minecraft:iron",pattern:"minecraft:coast"}]"#),
        &trimmed
    ));
    let disc = stack_with("minecraft:music_disc_cat", 1, None);
    assert!(stack_matches_in(
        &env,
        &pred(r#"[minecraft:jukebox_playable~{song:"minecraft:cat"}]"#),
        &disc
    ));
    let egg = stack_with(
        "minecraft:stone",
        1,
        Some(r#"{"minecraft:villager/variant":"minecraft:plains"}"#),
    );
    assert!(stack_matches_in(
        &env,
        &pred(r#"[minecraft:villager/variant~"minecraft:plains"]"#),
        &egg
    ));

    // 9. Existence predicates (`comp~{}`) and `count` pseudo-component presence.
    assert!(stack_matches_in(
        &env,
        &pred("[minecraft:max_stack_size~{}]"),
        &plain_stone
    ));
    assert!(stack_matches_in(&env, &pred("[count]"), &plain_stone));
    assert!(!stack_matches_in(&env, &pred("[!count]"), &plain_stone));
    assert!(stack_matches_in(&env, &pred("[count=1b]"), &plain_stone));
    let removed_use_effects = stack_with(
        "minecraft:stone",
        1,
        Some(r#"{"!minecraft:use_effects":{}}"#),
    );
    assert!(stack_matches_in(
        &env,
        &pred("[!minecraft:use_effects]"),
        &removed_use_effects
    ));
    assert!(!stack_matches_in(
        &env,
        &pred("[minecraft:use_effects~{}]"),
        &removed_use_effects
    ));
}

#[test]
fn exact_component_predicates_compare_decoded_effective_values() {
    let items = test_items();
    let registries = Registries::default();
    let no_tags = |_: &str, _: &str| Vec::new();
    let env = PredicateEnv {
        items: &items,
        registries: &registries,
        tag_lookup: &no_tags,
    };

    // Plain firework rocket vs explicit default explosions & Int flight_duration.
    let plain_rocket = stack_with("minecraft:firework_rocket", 1, None);
    assert!(stack_matches_in(
        &env,
        &pred("[minecraft:fireworks={flight_duration:1,explosions:[]}]"),
        &plain_rocket
    ));
    assert!(stack_matches_in(
        &env,
        &pred("[minecraft:fireworks={flight_duration:1b}]"),
        &plain_rocket
    ));
    assert!(!stack_matches_in(
        &env,
        &pred("[minecraft:fireworks={flight_duration:2,explosions:[]}]"),
        &plain_rocket
    ));

    // Plain writable_book prototype `{}` equals `{pages:[]}`.
    let plain_book = stack_with("minecraft:writable_book", 1, None);
    assert!(stack_matches_in(
        &env,
        &pred("[minecraft:writable_book_content={pages:[]}]"),
        &plain_book
    ));

    // Attribute modifiers: Int amount vs Double amount and omitted slot vs slot:"any".
    let armor_item = stack_with(
        "minecraft:stone",
        1,
        Some(
            r#"{"minecraft:attribute_modifiers":[{type:"minecraft:armor",amount:1.0d,id:"minecraft:fz",operation:"add_value"}]}"#,
        ),
    );
    assert!(stack_matches_in(
        &env,
        &pred(
            r#"[minecraft:attribute_modifiers=[{type:"armor",amount:1,id:"fz",operation:"add_value",slot:"any"}]]"#
        ),
        &armor_item
    ));

    // Death protection `{}` equals `{death_effects:[]}`.
    let dp = stack_with(
        "minecraft:stone",
        1,
        Some(r#"{"minecraft:death_protection":{}}"#),
    );
    assert!(stack_matches_in(
        &env,
        &pred("[minecraft:death_protection={death_effects:[]}]"),
        &dp
    ));

    // Food, consumable, potion_contents, suspicious_stew_effects defaults.
    let food = stack_with(
        "minecraft:stone",
        1,
        Some(r#"{"minecraft:food":{nutrition:2,saturation:0.5f}}"#),
    );
    assert!(stack_matches_in(
        &env,
        &pred("[minecraft:food={nutrition:2,saturation:0.5d,can_always_eat:false}]"),
        &food
    ));
    let potion = stack_with(
        "minecraft:potion",
        1,
        Some(r#"{"minecraft:potion_contents":"minecraft:swiftness"}"#),
    );
    assert!(stack_matches_in(
        &env,
        &pred(r#"[minecraft:potion_contents={potion:"swiftness",custom_effects:[]}]"#),
        &potion
    ));

    // Raw custom_data stays tag-type strict (`1b != 1`).
    let custom = stack_with(
        "minecraft:stone",
        1,
        Some(r#"{"minecraft:custom_data":{a:1b}}"#),
    );
    assert!(stack_matches_in(
        &env,
        &pred("[minecraft:custom_data={a:1b}]"),
        &custom
    ));
    assert!(!stack_matches_in(
        &env,
        &pred("[minecraft:custom_data={a:1}]"),
        &custom
    ));

    // Fireworks flight_duration 128..=255 survives Horizon's signed Tag::Byte serialization
    // in both `~` and `=`.
    let high_flight = stack_with(
        "minecraft:firework_rocket",
        1,
        Some(r#"{"minecraft:fireworks":{flight_duration:200}}"#),
    );
    assert!(stack_matches_in(
        &env,
        &pred("[minecraft:fireworks~{flight_duration:200}]"),
        &high_flight
    ));
    assert!(stack_matches_in(
        &env,
        &pred("[minecraft:fireworks={flight_duration:200,explosions:[]}]"),
        &high_flight
    ));
    assert!(!stack_matches_in(
        &env,
        &pred("[minecraft:fireworks~{flight_duration:-56}]"),
        &high_flight
    ));

    // Flattened SNBT string custom_data patches match `custom_data~`.
    let flattened_custom = stack_with(
        "minecraft:stone",
        1,
        Some(r#"{"minecraft:custom_data":"{a:1b,b:2}"}"#),
    );
    assert!(stack_matches_in(
        &env,
        &pred("[minecraft:custom_data~{a:1b}]"),
        &flattened_custom
    ));
    assert!(stack_matches_in(
        &env,
        &pred(r#"[minecraft:custom_data~"{a:1b}"]"#),
        &flattened_custom
    ));
    assert!(stack_matches_in(
        &env,
        &pred("[minecraft:custom_data~{}]"),
        &flattened_custom
    ));
    assert!(!stack_matches_in(
        &env,
        &pred("[minecraft:custom_data~{a:1}]"),
        &flattened_custom
    ));

    // MobEffectInstance: show_icon defaults to show_particles; hidden_effect is Details
    // (no id required) and ignored by MobEffectInstance.equals.
    let hidden_fx = stack_with(
        "minecraft:potion",
        1,
        Some(
            r#"{"minecraft:potion_contents":{custom_effects:[{id:"minecraft:speed",duration:200,show_particles:false,hidden_effect:{amplifier:1b,duration:100}}]}}"#,
        ),
    );
    assert!(stack_matches_in(
        &env,
        &pred(
            r#"[minecraft:potion_contents={custom_effects:[{id:"speed",duration:200,show_particles:false,show_icon:false}]}]"#
        ),
        &hidden_fx
    ));
    assert!(!stack_matches_in(
        &env,
        &pred(
            r#"[minecraft:potion_contents={custom_effects:[{id:"speed",duration:200,show_particles:false,show_icon:true}]}]"#
        ),
        &hidden_fx
    ));
    assert!(stack_matches_in(
        &env,
        &pred(
            r#"[minecraft:potion_contents={custom_effects:[{id:"speed",duration:200,show_particles:false,hidden_effect:{amplifier:3b,duration:50}}]}]"#
        ),
        &hidden_fx
    ));

    // Unknown record fields are ignored, while malformed known fields fail equality.
    let cons = stack_with("minecraft:stone", 1, Some(r#"{"minecraft:consumable":{}}"#));
    assert!(stack_matches_in(
        &env,
        &pred(r#"[minecraft:consumable={animation:"eat",unknown:1}]"#),
        &cons
    ));
    assert!(!stack_matches_in(
        &env,
        &pred("[minecraft:consumable={animation:1}]"),
        &cons
    ));
    assert!(!stack_matches_in(
        &env,
        &pred("[minecraft:potion_contents={potion:1}]"),
        &potion
    ));

    // Decoded text component equality across string, object, and list forms on
    // written_book_content pages, custom_name, item_name, and lore.
    let book_list_page = stack_with(
        "minecraft:written_book",
        1,
        Some(
            r#"{"minecraft:written_book_content":{title:"Tales",author:"Alex",pages:[["Page 1"],[{text:"Hi",color:"red",bold:true},"!"]]}}"#,
        ),
    );
    assert!(stack_matches_in(
        &env,
        &pred(
            r##"[minecraft:written_book_content~{pages:{contains:["Page 1",{text:"Hi",color:"#ff5555",bold:1b,extra:["!"]}]}}]"##
        ),
        &book_list_page
    ));
    assert!(stack_matches_in(
        &env,
        &pred(r#"[minecraft:written_book_content~{pages:{contains:[["Page 1"]]}}]"#),
        &book_list_page
    ));
    assert!(stack_matches_in(
        &env,
        &pred(
            r#"[minecraft:written_book_content={title:"Tales",author:"Alex",pages:[{type:"text",text:"Page 1",extra:[]},{text:"Hi",color:"red",bold:true,extra:["!"]}]}]"#
        ),
        &book_list_page
    ));
    let named = stack_with(
        "minecraft:stone",
        1,
        Some(
            r#"{"minecraft:custom_name":["Page 1"],"minecraft:item_name":["Blade"],"minecraft:lore":[["Line 1"],[{text:"A",italic:false},"B"]]}"#,
        ),
    );
    assert!(stack_matches_in(
        &env,
        &pred(
            r#"[minecraft:custom_name="Page 1",minecraft:item_name={text:"Blade"},minecraft:lore=["Line 1",{text:"A",italic:0b,extra:["B"]}]]"#
        ),
        &named
    ));

    // Inline armor trim holders (vanilla 26.3) match identically across decoded forms.
    let inline_trim = stack_with(
        "minecraft:diamond_sword",
        1,
        Some(
            r#"{"minecraft:trim":{material:{palette_id:"minecraft:gold",description:"Inline material"},pattern:{asset_id:"minecraft:coast",description:"Inline pattern",decal:0b}}}"#,
        ),
    );
    assert!(stack_matches_in(
        &env,
        &pred(
            r#"[minecraft:trim={material:{palette_id:"gold",description:["Inline material"]},pattern:{asset_id:"coast",description:{text:"Inline pattern"}}}]"#
        ),
        &inline_trim
    ));
    assert!(!stack_matches_in(
        &env,
        &pred(
            r#"[minecraft:trim={material:{palette_id:"gold",description:"Inline material"},pattern:{asset_id:"coast",description:"Inline pattern",decal:true}}]"#
        ),
        &inline_trim
    ));
    let inline_trim_num_decal = stack_with(
        "minecraft:diamond_sword",
        1,
        Some(
            r#"{"minecraft:trim":{material:{palette_id:"minecraft:gold",description:"Inline material"},pattern:{asset_id:"minecraft:coast",description:"Inline pattern",decal:1}}}"#,
        ),
    );
    assert!(stack_matches_in(
        &env,
        &pred(
            r#"[minecraft:trim={material:{palette_id:"gold",description:"Inline material"},pattern:{asset_id:"coast",description:"Inline pattern",decal:true}}]"#
        ),
        &inline_trim_num_decal
    ));
    assert!(!stack_matches_in(
        &env,
        &pred(
            r#"[minecraft:trim={material:{palette_id:"gold",description:"Inline material"},pattern:{asset_id:"coast",description:"Inline pattern",decal:false}}]"#
        ),
        &inline_trim_num_decal
    ));

    // 26.3 compound pot_decorations with ItemStackTemplate sides.
    let pot = stack_with(
        "minecraft:stone",
        1,
        Some(r#"{"minecraft:pot_decorations":{back:{id:"minecraft:brick"}}}"#),
    );
    assert!(stack_matches_in(
        &env,
        &pred(r#"[minecraft:pot_decorations={back:{id:"brick",count:1}}]"#),
        &pot
    ));
    assert!(!stack_matches_in(
        &env,
        &pred("[minecraft:pot_decorations={}]"),
        &pot
    ));

    // Firework explosion color byte/long arrays survive stack decode and match `=`.
    let byte_array_star = stack_with(
        "minecraft:firework_star",
        1,
        Some(
            r#"{"minecraft:firework_explosion":{shape:"star",colors:[B;1b,-1b],fade_colors:[L;2L]}}"#,
        ),
    );
    assert!(stack_matches_in(
        &env,
        &pred(
            r#"[minecraft:firework_explosion={shape:"star",colors:[B;1b,-1b],fade_colors:[L;2L]}]"#
        ),
        &byte_array_star
    ));
    assert!(stack_matches_in(
        &env,
        &pred(r#"[minecraft:firework_explosion={shape:"star",colors:[1,-1],fade_colors:[2]}]"#),
        &byte_array_star
    ));

    // Firework explosion numeric list colors (`[1.0f]`) and float boolean flags (`has_trail:1.0f`).
    let float_star = stack_with(
        "minecraft:firework_star",
        1,
        Some(
            r#"{"minecraft:firework_explosion":{shape:"star",colors:[1.0f],fade_colors:[2.0d],has_trail:1.0f,has_twinkle:1}}"#,
        ),
    );
    assert!(stack_matches_in(
        &env,
        &pred(
            r#"[minecraft:firework_explosion={shape:"star",colors:[1],fade_colors:[2],has_trail:true,has_twinkle:true}]"#
        ),
        &float_star
    ));
    assert!(stack_matches_in(
        &env,
        &pred(r#"[minecraft:firework_explosion~{shape:"star",has_trail:true,has_twinkle:true}]"#),
        &float_star
    ));
}

#[test]
fn bare_tilde_sub_predicates_match_any_stack() {
    let items = test_items();
    let registries = Registries::default();
    let no_tags = |_: &str, _: &str| Vec::new();
    let env = PredicateEnv {
        items: &items,
        registries: &registries,
        tag_lookup: &no_tags,
    };
    let plain_stone = stack_with("minecraft:stone", 1, None);
    let plain_sword = stack_with("minecraft:diamond_sword", 1, None);
    let plain_rocket = stack_with("minecraft:firework_rocket", 1, None);
    for (p, stack) in [
        ("[minecraft:custom_data~]", &plain_stone),
        ("[minecraft:enchantments~]", &plain_stone),
        ("[minecraft:damage~]", &plain_sword),
        ("[minecraft:damage~]", &plain_stone),
        ("[minecraft:container~]", &plain_stone),
        ("[minecraft:fireworks~]", &plain_stone),
        ("[minecraft:fireworks~]", &plain_rocket),
    ] {
        assert!(stack_matches_in(&env, &pred(p), stack), "{p}");
    }
    assert!(!stack_matches_in(
        &env,
        &pred("[!minecraft:damage~]"),
        &plain_sword
    ));
}
