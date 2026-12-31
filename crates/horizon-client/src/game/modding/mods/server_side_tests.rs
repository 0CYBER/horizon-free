use mod_api::*;

struct Reloads;
#[mod_api::__subscriptions]
impl Hooks for Reloads {
    fn add_client_reload_listeners(
        &self,
        _: &dyn ClientHost,
        _: &mut AddClientReloadListenersEvent<'_>,
    ) {
    }
}
struct Hider;
#[mod_api::horizon_part]
impl BlockPart for Hider {
    fn block_render_visibility(&self, _: &dyn ClientHost, _: &mut BlockRenderVisibilityEvent) {}
}
struct HidesLogs;
#[mod_api::__subscriptions]
impl Hooks for HidesLogs {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        r.block_part_tag("minecraft:logs", Hider);
    }
}
struct Pings;
#[mod_api::__subscriptions]
impl Hooks for Pings {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        let mut payloads = r.payload_handlers();
        let mut required = payloads.registrar("1");
        required.play_to_client(PayloadId("pings:ping".into()), None);
        required.play_to_client(PayloadId("pings:pong".into()), None);
        required
            .optional()
            .play_to_client(PayloadId("pings:hint".into()), None);
    }
}
struct Quiet;
#[mod_api::__subscriptions]
impl Hooks for Quiet {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        r.payload_handlers()
            .registrar("1")
            .optional()
            .play_to_client(PayloadId("quiet:hint".into()), None);
    }
}
struct Accept;
impl IPayloadHandler for Accept {
    fn handle(
        &self,
        _: PayloadBytes,
        _: &mut dyn IPayloadContext,
    ) -> Result<(), PayloadHandleError> {
        Ok(())
    }
}
struct Asks;
#[mod_api::__subscriptions]
impl Hooks for Asks {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        let mut payloads = r.payload_handlers();
        let mut required = payloads.registrar("1");
        required.play_to_server(PayloadId("asks:up".into()), std::sync::Arc::new(Accept));
        required
            .optional()
            .play_to_server(PayloadId("asks:hint".into()), std::sync::Arc::new(Accept));
    }
}

#[test]
fn a_both_optional_mod_stays_out_of_the_join_list_in_every_direction() {
    use horizon_protocol::mod_list::{self, compare, encode};
    let optional = [super::announced_entry("jade", "0.1.4", Side::BothOptional)];
    assert_eq!(optional[0].side, mod_list::Side::Client);
    assert!(mod_list::decode(&encode(&optional)).unwrap().is_empty());
    assert!(compare(&optional, &[]).is_empty());
    assert!(compare(&[], &optional).is_empty());
    assert!(
        compare(
            &optional,
            &[super::announced_entry("jade", "0.2.0", Side::BothOptional)]
        )
        .is_empty()
    );
    let both = super::announced_entry("shared", "1", Side::Both);
    assert_eq!(both.side, mod_list::Side::Both);
    assert_eq!(mod_list::decode(&encode(&[both])).unwrap().len(), 1);
}

/// What a joining client must have is named for its own mod only: a client hook, a part
/// listening to one, the first required clientbound payload. An optional payload is not.
/// A mod that runs on both sides with no other half is also refused for any required
/// payload direction.
#[test]
fn what_a_client_must_have_is_named_for_its_mod_only() {
    let mods: Mods = vec![
        ModEntry::new("reloads", Box::new(Reloads)),
        ModEntry::new("hides_logs", Box::new(HidesLogs)),
        ModEntry::new("pings", Box::new(Pings)),
        ModEntry::new("quiet", Box::new(Quiet)),
        ModEntry::new("asks", Box::new(Asks)),
    ]
    .into();
    mod_platform::__private::part_tests::install_parts_fixture(&mods).unwrap();
    mod_platform::testing::with_mods(mods, || {
        assert_eq!(
            mod_api::__private::client_requirement("reloads").unwrap(),
            "listens to the client hook add_client_reload_listeners"
        );
        assert_eq!(
            mod_api::__private::client_requirement("hides_logs").unwrap(),
            format!(
                "attaches the part {}, which listens to the client hook block_render_visibility",
                std::any::type_name::<Hider>()
            )
        );
        assert_eq!(
            mod_api::__private::client_requirement("pings").unwrap(),
            "sends the required payload pings:ping to clients"
        );
        assert_eq!(mod_api::__private::client_requirement("quiet"), None);
        assert_eq!(
            mod_api::__private::required_payload("pings").unwrap(),
            "sends the required payload pings:ping to clients"
        );
        assert_eq!(
            mod_api::__private::required_payload("asks").unwrap(),
            "sends the required payload asks:up to servers"
        );
        assert_eq!(mod_api::__private::required_payload("quiet"), None);
    });
}
