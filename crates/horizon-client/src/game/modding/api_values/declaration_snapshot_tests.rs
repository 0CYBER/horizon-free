use super::*;
#[test]
fn declarations_keep_supported_blocks_and_rule_positions() {
    static KEY: std::sync::OnceLock<mod_api::BoolGameRuleKey> = std::sync::OnceLock::new();
    // Use registration, the owner of declaration validation.
    struct Mod;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Mod {
        fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
            r.declare_block_entity_type("machine", vec!["test:second".into(), "test:first".into()]);
            r.game_rule_category("machines").unwrap();
            KEY.set(r.game_rule_bool("active", "test:machines", true).unwrap())
                .unwrap();
        }
    }
    install_parts(&[mod_api::ModEntry::new("test", Box::new(Mod))]).unwrap();
    let declarations = block_entity_declarations();
    assert_eq!(declarations[0].id, "test:machine");
    assert_eq!(declarations[0].blocks, ["test:second", "test:first"]);
    let registry = game_rule_registry();
    let key = *KEY.get().unwrap();
    assert_eq!(
        mod_api::__private::game_rule_bool_slot(key),
        registry.position("test:active")
    );
    assert_eq!(
        registry.rule("test:active").unwrap().default,
        horizon_client_core::gamerules::Value::Bool(true)
    );
}
