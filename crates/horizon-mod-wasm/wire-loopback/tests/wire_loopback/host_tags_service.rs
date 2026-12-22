use super::*;

/// A server hook lends no `tags` frame resource: `host.tags()` reaches the merged-tag service
/// through the host the call hands over instead of faulting with `Missing("tags")`.
#[test]
fn server_hook_reaches_tags_through_its_host() {
    use mod_api::ServerHost;
    mod_api::__private::initialize().unwrap();
    let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
    struct Shovels;
    impl mod_api::Tags for Shovels {
        fn key(&self, id: &mod_api::Identifier) -> Option<mod_api::TagKey> {
            mod_api::__private::tag_key(id)
        }
        fn name(&self, tag: mod_api::TagKey) -> Option<mod_api::Identifier> {
            mod_api::__private::with_tag_name(tag, |name| mod_api::Identifier::parse(name?).ok())
        }
        fn item_tag_names(&self) -> Option<Vec<mod_api::Identifier>> {
            Some(vec![
                mod_api::Identifier::parse("minecraft:empty_bound").unwrap(),
                mod_api::Identifier::parse("minecraft:shovels").unwrap(),
            ])
        }
        fn entity_type_tags(&self, entity_type: &str) -> Option<Vec<mod_api::TagKey>> {
            let tag = |name: &str| {
                mod_api::__private::tag_key(&mod_api::Identifier::parse(name).unwrap()).unwrap()
            };
            match entity_type {
                "minecraft:zombie" => Some(vec![tag("minecraft:shovels"), tag("minecraft:undead")]),
                _ => Some(Vec::new()),
            }
        }
        fn block_entity_type_tags(&self, block_entity_type: &str) -> Option<Vec<mod_api::TagKey>> {
            let tag = |name: &str| {
                mod_api::__private::tag_key(&mod_api::Identifier::parse(name).unwrap()).unwrap()
            };
            match block_entity_type {
                "minecraft:furnace" => Some(vec![tag("test:machines")]),
                _ => Some(Vec::new()),
            }
        }
    }
    struct World;
    impl mod_api::Host for World {}
    mod_api::impl_host_areas!(World, except(tags));
    impl mod_api::prelude::TagsHost for World {
        fn tags(&self) -> &dyn mod_api::Tags {
            &Shovels
        }
    }
    impl ServerHost for World {}
    mod_api::impl_server_host_areas!(World);
    let mut frame = boundary::Frame::default();
    frame.set_server_host(&World);
    let mut cx = boundary::Cx::default();
    cx.frames.push(frame);
    let cx = std::cell::RefCell::new(cx);
    guest::set_transport(Some(Rc::new(move |id, bytes| {
        let mut out = Writer::new();
        unsafe { boundary::serve(id, &mut *cx.borrow_mut(), bytes, &mut out) }.unwrap();
        out.into_bytes()
    })));
    let host: &dyn ServerHost = &guest::Guest;
    let shovels = mod_api::Identifier::parse("minecraft:shovels").unwrap();
    let empty_bound = mod_api::Identifier::parse("minecraft:empty_bound").unwrap();
    assert_eq!(
        host.tags().item_tag_names(),
        Some(vec![empty_bound, shovels.clone()])
    );
    let key = host.tags().key(&shovels).expect("the host's tags answer");
    assert_eq!(host.tags().name(key), Some(shovels.clone()));
    let listed = |keys: Option<Vec<mod_api::TagKey>>| {
        keys.map(|keys| {
            keys.into_iter()
                .map(|key| host.tags().name(key).unwrap())
                .collect::<Vec<_>>()
        })
    };
    let undead = mod_api::Identifier::parse("minecraft:undead").unwrap();
    assert_eq!(
        listed(host.tags().entity_type_tags("minecraft:zombie")),
        Some(vec![shovels.clone(), undead])
    );
    assert_eq!(
        listed(host.tags().entity_type_tags("minecraft:cow")),
        Some(Vec::new())
    );
    let machines = mod_api::Identifier::parse("test:machines").unwrap();
    assert_eq!(
        listed(host.tags().block_entity_type_tags("minecraft:furnace")),
        Some(vec![machines])
    );
    assert_eq!(
        listed(host.tags().block_entity_type_tags("minecraft:hopper")),
        Some(Vec::new())
    );
    guest::set_transport(None);
}
