//! Retry one failed start. Never edit the installed set or the build other instances may share.
use super::*;
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recovery {
    instance: String,
    failed: String,
    base: String,
    inputs: BTreeMap<String, String>,
    previous: Vec<LeftOut>,
    tried: Vec<(String, String)>,
    named: Option<String>,
    rollback: Option<String>,
}

impl Recovery {
    pub fn after_exit(
        instance: &Instance,
        tag: &str,
        code: Option<i32>,
        lines: &std::collections::VecDeque<String>,
    ) -> Option<Self> {
        if instance.version.as_deref() != Some(tag)
            || !is_native(tag)
            || !tag.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        {
            return None;
        }
        let record = crate::native_status::record(tag)?;
        let named = (code == Some(1))
            .then(|| start_refusal(lines, &record))
            .flatten();
        Self::read(&instance.id, tag, &record, named).filter(|r| published(&r.base))
    }

    pub(super) fn read(
        instance: &str,
        tag: &str,
        record: &serde_json::Value,
        named: Option<&str>,
    ) -> Option<Self> {
        if record["external_source"] != false
            || record["target"] != "client"
            || record["rules"] != RULES
        {
            return None;
        }
        let mut inputs = BTreeMap::new();
        let mut tried = Vec::new();
        let mut previous = Vec::new();
        for row in record["mods"].as_array()? {
            let id = row["id"].as_str()?.to_owned();
            if row["trial"] == true {
                tried.push((id.clone(), row["version"].as_str()?.to_owned()));
            }
            inputs.insert(id, row["sha256"].as_str()?.to_owned());
        }
        for row in record["left_out"].as_array()? {
            let left = LeftOut::from_json(row)?;
            inputs.insert(left.id.clone(), row["sha256"].as_str()?.to_owned());
            previous.push(left);
        }
        let named = named
            .filter(|id| tried.iter().any(|(m, _)| m == id))
            .map(str::to_owned);
        let base = record["base"].as_str()?.to_owned();
        (!tried.is_empty()).then(|| Self {
            instance: instance.into(),
            failed: tag.into(),
            base,
            inputs,
            previous,
            tried,
            named,
            rollback: None,
        })
    }

    pub fn applies(&self, instance: &Instance) -> bool {
        instance.id == self.instance && instance.version.as_ref() == Some(&self.failed)
    }

    pub fn previous(&self, instance: &Instance) -> Option<String> {
        let (tag, old) = instance.held.previous_native.as_ref()?;
        (self.applies(instance) && tag == &self.failed && old != &self.base && published(old))
            .then(|| old.clone())
    }

    pub fn automatic(&self) -> bool {
        self.named.is_some()
    }

    pub fn summary(&self) -> String {
        let ids = self
            .tried
            .iter()
            .map(|(id, _)| id.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        trf(
            "Horizon couldn't start after trying these mods: {mods}. The cause is unknown.",
            &[("mods", &ids)],
        )
    }

    pub fn go_back(mut self, previous: String) -> (String, BackUp) {
        self.rollback = Some(previous.clone());
        (
            previous,
            BackUp::Retry(Box::new(self), Box::new(BackUp::Ask)),
        )
    }

    fn accepts(&self, enabled: &[crate::native_status::Mod]) -> bool {
        enabled.len() == self.inputs.len()
            && self.inputs.iter().all(|(id, hash)| {
                enabled
                    .iter()
                    .any(|(m, _, digest)| m == id && digest.as_ref() == Some(hash))
            })
    }

    pub(super) fn current(&self, home: &Path) -> bool {
        self.accepts(&crate::native_status::enabled_now(home))
    }

    pub fn retry(self) -> (String, BackUp) {
        (
            self.base.clone(),
            BackUp::Retry(Box::new(self), Box::new(BackUp::Ask)),
        )
    }

    fn skipped(&self) -> impl Iterator<Item = &(String, String)> {
        self.tried
            .iter()
            .filter(|(id, _)| self.named.as_ref().is_none_or(|m| m == id))
    }

    pub(super) fn exclusions(
        &self,
        base: &str,
        digests: &HashMap<String, String>,
    ) -> Result<Vec<LeftOut>, Failed> {
        if self.rollback.as_ref().unwrap_or(&self.base) != base
            || self.inputs.len() != digests.len()
            || !self
                .inputs
                .iter()
                .all(|(id, sha)| digests.get(id) == Some(sha))
        {
            return Err(Failed::Other(crate::held_update::changed().into()));
        }
        if self.rollback.is_some() {
            return Ok(Vec::new());
        }
        let mut left = self.previous.clone();
        left.extend(self.skipped().map(|(id, version)| {
            LeftOut {
                id: id.clone(),
                version: version.clone(),
                why: Why::Unfit(
                    if self.automatic() {
                        tr("the game refused this mod at startup")
                    } else {
                        tr("left out at your request after a failed start")
                    }
                    .into(),
                ),
            }
        }));
        Ok(left)
    }

    // Distinguish both the failed build and each choice of exclusions, even for the same SDK.
    pub(super) fn cache_key(&self, sdk: &str) -> String {
        let mut key = format!("{sdk}:retry:{}", self.failed);
        if self.rollback.is_some() {
            return format!("{key}:rollback");
        }
        for (id, _) in self.skipped() {
            key.push(':');
            key.push_str(id);
        }
        key
    }
}

fn published(tag: &str) -> bool {
    (backend::is_game_tag(tag)
        && tag
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b".-_".contains(&c)))
        || horizon_release_sign::Channel::of(tag)
            .is_some_and(|channel| horizon_release_sign::is_build(channel, tag))
}

/// RuntimeError lists all missing or mismatched code packages below one
/// heading. Require one terminal row with the exact id and version we built.
fn start_refusal<'a>(
    lines: &'a std::collections::VecDeque<String>,
    record: &serde_json::Value,
) -> Option<&'a str> {
    let Some(header) = lines
        .iter()
        .position(|line| line == "Horizon: Compiled native mods cannot be loaded:")
    else {
        return refusal(lines.iter().map(String::as_str));
    };
    let (id, rest) = lines.get(header + 1)?.split_once(' ')?;
    let mut tail = lines
        .iter()
        .skip(header + 2)
        .filter(|line| !line.is_empty());
    if tail.next().is_some_and(|line| {
        line != "Restore the packages exported with this executable, or rebuild it."
    }) || tail.next().is_some()
    {
        return None;
    }
    let entry = record["mods"]
        .as_array()?
        .iter()
        .find(|row| row["id"] == id)?;
    let detail = rest.strip_prefix(entry["version"].as_str()?)?;
    (detail.starts_with(": ")
        || (detail.starts_with(" (") && detail.contains(") requires its code package at ")))
    .then_some(id)
}

// These are the host's terminal diagnostics. A shared target or conflicting reports do not
// identify a single mod. Never infer a name from a panic, a stack frame or a path.
fn refusal<'a>(lines: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let mut ids = lines.filter_map(|line| {
        let msg = line.strip_prefix("Horizon: ")?;
        let detail = msg
            .strip_prefix("mod load refused: ")
            .or_else(|| msg.strip_prefix("refusing native startup: mod "))
            .or_else(|| {
                msg.strip_suffix(": a patched copy was already installed; the game was not started")
            })?;
        Some(detail.split_once(": ").map_or("", |(id, _)| id))
    });
    let id = ids.next()?;
    (!id.is_empty() && !id.contains(',') && ids.all(|other| other == id)).then_some(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn failed(named: Option<&str>) -> Recovery {
        Recovery::read(
            "profile",
            "native-1234567-000000000000",
            &serde_json::json!({
                "rules":RULES, "external_source":false,"target":"client","base":"nightly-new",
                "left_out":[{"id":"earlier","version":"1","why":"unfit","with":"old","sha256":"d"}],
                "mods":[
                    {"id":"first","version":"1","sha256":"a","trial":true},
                    {"id":"second","version":"2","sha256":"b","trial":true},
                    {"id":"third","version":"3","sha256":"c","trial":false}
                ]
            }),
            named,
        )
        .unwrap()
    }
    fn ids(r: &Recovery) -> Vec<String> {
        r.exclusions("nightly-new", &r.inputs.clone().into_iter().collect())
            .unwrap()
            .into_iter()
            .map(|m| m.id)
            .collect()
    }
    #[test]
    fn one_refused_trial_keeps_the_other_two_running() {
        for line in [
            "Horizon: mod load refused: second: missing dependency",
            "Horizon: second: game::tick: a patched copy was already installed; the game was not started",
            "Horizon: refusing native startup: mod second: lib.so: invalid library file",
        ] {
            let r=failed(refusal([line].into_iter()));
            assert!(r.automatic());
            assert_eq!(ids(&r), ["earlier","second"]);
        }
    }

    #[test]
    fn an_unknown_exit_only_offers_to_leave_out_the_trials() {
        for lines in [
            vec!["panic in first"],
            vec!["Horizon: first, second: game::tick: a patched copy was already installed; the game was not started"],
            vec!["Horizon: mod load refused: third: error"],
            vec!["Horizon: mod load refused: first: error","Horizon: mod load refused: second: error"],
        ] {
            let r=failed(refusal(lines.into_iter()));
            assert!(!r.automatic());
            assert_eq!(ids(&r),["earlier","first","second"]);
        }
    }

    #[test]
    fn retry_refuses_replaced_files_and_never_reuses_a_different_choice() {
        let r = failed(Some("second"));
        let mut files: HashMap<_, _> = r.inputs.clone().into_iter().collect();
        files.insert("second".into(), "new".into());
        assert!(r.exclusions("nightly-new", &files).is_err());
        assert_ne!(r.cache_key("sdk"), failed(None).cache_key("sdk"));
        assert_ne!(r.cache_key("sdk"), failed(Some("first")).cache_key("sdk"));
    }

    #[test]
    fn accepting_a_backup_keeps_the_refusal_and_never_waives_a_new_world() {
        let _guard = super::super::tests::scratch_state();
        let root = tempfile::tempdir().unwrap();
        let home = root.path();
        let r = failed(Some("second"));
        let left = r
            .exclusions("nightly-new", &r.inputs.clone().into_iter().collect())
            .unwrap();
        let (_, ask) = r.clone().retry();
        let build = |answer| guard_worlds(home, &left, &[], "nightly-new", answer, &|_| {});
        super::super::tests::save_world(home, "Hills", "second");
        let Err(Failed::Worlds(first)) = build(&ask) else {
            panic!("missing backup offer")
        };
        assert_eq!(first.mods, ["second"]);
        assert_eq!(first.agreed.recovery(), Some(&r));
        assert!(!home.join("backups").exists());
        super::super::tests::save_world(home, "Lakes", "second");
        let Err(Failed::Worlds(both)) = build(&first.agreed) else {
            panic!("new world was not shown")
        };
        assert_eq!(both.worlds.len(), 2);
        build(&both.agreed).unwrap();
        assert_eq!(fs::read_dir(home.join("backups")).unwrap().count(), 2);
    }

    #[test]
    fn both_recovery_choices_reject_a_same_id_replacement_before_play() {
        let r = failed(None);
        let mut files = r
            .inputs
            .iter()
            .map(|(id, sha)| (id.clone(), "1".into(), Some(sha.clone())))
            .collect::<Vec<_>>();
        assert!(r.accepts(&files));
        files[0].2 = Some("changed".into());
        assert!(!r.accepts(&files));
    }
    #[test]
    fn returning_to_the_previous_build_keeps_the_failed_instance_through_consent() {
        let r = failed(None);
        let (_, answer) = r.go_back("old".into());
        let agreed = answer.and(BackUp::Shown(vec![]));
        let retry = agreed.recovery().expect("lost the instance that failed");
        assert_eq!(retry.failed, "native-1234567-000000000000");
        assert_eq!(retry.rollback.as_deref(), Some("old"));
        assert!(retry
            .exclusions("old", &retry.inputs.clone().into_iter().collect())
            .unwrap()
            .is_empty());
    }
}
