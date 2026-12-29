//! Events that got fields after an SDK was published, or whose host or a field's type changed. A
//! mod of that SDK gets the event it knows: [`names::layouts`](super::names::layouts) hashes the
//! call as it was for the revisions before `since`, and the host neither sends what was added nor
//! waits for it in the answer.
use super::Method;
use super::ty::{Field, Ty, Types};

/// Name a hook here when its event changes, and how it was.
pub(super) const GROWN: &[Grown] = &[
    Grown::new("server_list_ping", 2, &["address"]),
    Grown {
        owner: "BlockEntityPart",
        ..Grown::new("can_place_item", 3, &["state"])
    },
    Grown {
        nested: Some("humanoid"),
        ..Grown::new("get_arm_pose", 3, &["is_swinging"])
    },
    Grown {
        nested: Some("humanoid"),
        ..Grown::new("arm_pose_transform", 3, &["is_swinging"])
    },
    Grown::new("explosion_detonate", 3, &["tnt_owner"]),
    Grown {
        owner: "BlockEntityPart",
        ..Grown::new("block_entity_update_tag", 3, &["level"])
    },
    // On the wire this is `neighbor_changed`, which had a host that couldn't write.
    Grown {
        owner: "BlockPart",
        host: Some(("LevelWriteHost", "LevelTicksHost")),
        ..Grown::new("neighbor_changed_v2", 3, &[])
    },
    Grown {
        owner: "BlockPart",
        reshaped: Some(("context", "PlacementContext")),
        ..Grown::new("state_for_placement", 3, &[])
    },
    Grown::new("entity_leave_level", 4, &["reason", "stack"]),
    Grown {
        owned: Some("crate::published_events::LivingHealEvent"),
        ..Grown::new("living_heal", 4, &["living"])
    },
    Grown::new("living_jump_power", 4, &["living"]),
    Grown::new("living_speed", 4, &["living"]),
    Grown::new("living_flying_speed", 4, &["living"]),
];

/// Each host a hook has now, with the one it had.
pub(super) fn older_hosts() -> std::collections::BTreeSet<(&'static str, &'static str)> {
    GROWN.iter().filter_map(|grown| grown.host).collect()
}

/// What one hook's event got.
pub(super) struct Grown {
    owner: &'static str,
    hook: &'static str,
    /// The wire revision that has the event as it is now.
    pub(super) since: u32,
    added: &'static [&'static str],
    /// A borrowed record within the event that got the fields.
    pub(super) nested: Option<&'static str>,
    /// The event as it was, if it borrowed nothing before: it was hashed as an owned type then.
    pub(super) owned: Option<&'static str>,
    /// The hook's host, and the one it had, a supertrait of it: an older mod is lent only that.
    pub(super) host: Option<(&'static str, &'static str)>,
    /// A `&` field, never handed back, that crossed in another form, and the type
    /// `wire::published` keeps for it.
    pub(super) reshaped: Option<(&'static str, &'static str)>,
}

impl Grown {
    const fn new(hook: &'static str, since: u32, added: &'static [&'static str]) -> Self {
        Self {
            owner: "Hooks",
            hook,
            since,
            added,
            nested: None,
            owned: None,
            host: None,
            reshaped: None,
        }
    }

    /// What the event of hook `m` got, if anything. The API gate also reads the sources of older
    /// SDKs, whose events have none of it yet.
    pub(super) fn of(types: &Types<'_>, m: &Method) -> Option<&'static Self> {
        (GROWN.iter())
            .find(|grown| m.owner == grown.owner && m.name == grown.hook)
            .filter(|grown| grown.added.is_empty() || !grown.found(types, m).1.is_empty())
    }

    pub(super) fn adds(&self, field: &str) -> bool {
        self.added.contains(&field)
    }

    pub(super) fn older_position(&self) -> bool {
        self.hook == "can_place_item"
    }

    /// The type the event's `field` crossed as, if not as it does now.
    pub(super) fn reshapes(&self, field: &str) -> Option<&'static str> {
        (self.reshaped).and_then(|(name, was)| (name == field).then_some(was))
    }

    /// The definition of `m`'s event, and the fields it got.
    pub(super) fn event<'t>(&self, types: &'t Types<'_>, m: &Method) -> (usize, Vec<&'t Field>) {
        let (event, added) = self.found(types, m);
        assert_eq!(
            added.len(),
            self.added.len(),
            "{}'s added fields",
            self.hook
        );
        (event, added)
    }

    fn found<'t>(&self, types: &'t Types<'_>, m: &Method) -> (usize, Vec<&'t Field>) {
        let event = m.params.iter().find_map(|(_, ty)| match ty {
            Ty::Ref(inner, _) => match **inner {
                Ty::Named(def) => Some(def),
                _ => None,
            },
            _ => None,
        });
        let event = event.unwrap_or_else(|| panic!("{} has no event", self.hook));
        let mut fields = types.defs[event].borrowed.fields().unwrap_or_default();
        if let Some(nested) = self.nested {
            fields = fields
                .iter()
                .find(|f| f.rust == nested)
                .and_then(|f| match &f.ty {
                    Ty::Ref(inner, _) => match **inner {
                        Ty::Named(def) => types.defs[def].borrowed.fields(),
                        _ => None,
                    },
                    _ => None,
                })
                .unwrap_or_default();
        }
        (
            event,
            fields.iter().filter(|f| self.adds(&f.rust)).collect(),
        )
    }
}
