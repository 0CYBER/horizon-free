use super::*;

pub(super) fn instance_json(i: &instances::Instance, selected: bool) -> serde_json::Value {
    // Keep the machine-readable field for existing CLI and MCP clients.
    let channel = i.java.is_none().then_some("nightly");
    let pinned = i.version.as_deref().filter(|_| i.java.is_none());
    serde_json::json!({
        "id": i.id,
        "name": i.name,
        "kind": format!("{:?}", i.kind).to_lowercase(),
        "home": i.home,
        "icon": i.icon,
        "group": i.group,
        "selected": selected,
        "version": i.version,
        "version_label": i
            .version
            .as_deref()
            .and_then(horizon_launcher::developer_install::label),
        "channel": channel,
        "pinned": pinned,
        "java": i.java,
        "played_secs": i.played.as_secs(),
        "last_played_ms": i
            .last_played
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64),
    })
}

pub(super) fn instance_line(i: &instances::Instance, selected: bool) -> String {
    let mark = if selected { "*" } else { " " };
    let group = i
        .group
        .as_ref()
        .map(|g| format!("  [{g}]"))
        .unwrap_or_default();
    let target = match (&i.java, &i.version, i.last_played.is_some()) {
        (Some(java), _, _) => match &java.loader {
            Some(l) => format!(
                "  Minecraft {} (Java Edition) with {} {}",
                java.minecraft,
                l.kind.name(),
                l.version
            ),
            None => format!("  Minecraft {} (Java Edition)", java.minecraft),
        },
        (None, Some(v), true) => format!(
            "  {}",
            horizon_launcher::developer_install::label(v).unwrap_or_else(|| v.clone())
        ),
        (None, Some(v), false) => {
            let label = horizon_launcher::developer_install::label(v).unwrap_or_else(|| v.clone());
            format!(
                "  {}",
                trf("not played yet; stays on {version}", &[("version", &label)])
            )
        }
        (None, None, true) => format!("  {}", tr("follows the newest Nightly build")),
        (None, None, false) => format!(
            "  {}",
            tr("not played yet; follows the newest Nightly build")
        ),
    };
    let played = match i.last_played {
        Some(_) => format!("  {} played", instances::play_time(i.played)),
        None => String::new(),
    };
    format!(
        "{mark} {} ({}){target}{group}{played}\n    {}",
        i.name,
        i.id,
        i.home.display()
    )
}

/// The time in all instances, when it is more than that of any one listed.
pub(super) fn total_line(
    all: &[instances::Instance],
    total: std::time::Duration,
) -> Option<String> {
    let time = instances::play_time(total);
    all.iter()
        .all(|i| i.played < total && instances::play_time(i.played) != time)
        .then(|| trf("{time} across all instances", &[("time", &time)]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_total_follows_the_list_only_when_it_adds_something() {
        let hours = |h: u64| std::time::Duration::from_secs(h * 3600);
        let mut all = [1, 2].map(|_| test_instance(None, None));
        assert_eq!(total_line(&all, hours(0)), None);
        all[0].played = hours(3);
        assert_eq!(total_line(&all, hours(3)), None);
        all[1].played = hours(4);
        assert_eq!(
            total_line(&all, hours(7)).as_deref(),
            Some("7 h 00 min across all instances")
        );
    }

    fn test_instance(
        version: Option<&str>,
        last_played: Option<std::time::SystemTime>,
    ) -> instances::Instance {
        instances::Instance {
            id: "test".into(),
            name: "Test".into(),
            kind: instances::Kind::Own,
            work: PathBuf::from("/tmp/horizon/instances/test"),
            home: PathBuf::from("/tmp/horizon/instances/test"),
            icon: None,
            group: None,
            version: version.map(str::to_owned),
            held: Default::default(),
            native_profile: Default::default(),
            played: std::time::Duration::from_secs(if last_played.is_some() { 3600 } else { 0 }),
            last_played,
            launch: Default::default(),
            java: None,
        }
    }

    #[test]
    fn unplayed_instance_follows_nightly_in_text_and_json() {
        let nightly = test_instance(None, None);
        let text = instance_line(&nightly, true);
        assert!(
            text.contains("not played yet; follows the newest Nightly build"),
            "unexpected text: {text}"
        );
        let json = instance_json(&nightly, true);
        assert_eq!(json["channel"], "nightly");
        assert!(json["pinned"].is_null());
    }

    #[test]
    fn unplayed_pinned_instance_names_pinned_build_in_text_and_json() {
        let pinned = test_instance(Some("v0.2.97"), None);
        let text = instance_line(&pinned, false);
        assert!(
            text.contains("not played yet; stays on v0.2.97"),
            "unexpected text: {text}"
        );
        let json = instance_json(&pinned, false);
        assert_eq!(json["channel"], "nightly");
        assert_eq!(json["pinned"], "v0.2.97");
    }

    #[test]
    fn played_and_java_instances_keep_expected_text_and_json() {
        let played_at = Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000));

        let played_latest = test_instance(None, played_at);
        let text = instance_line(&played_latest, true);
        assert!(
            text.contains("follows the newest Nightly build") && text.contains("played"),
            "unexpected text: {text}"
        );
        assert!(!text.contains("not played yet"), "unexpected text: {text}");
        let json = instance_json(&played_latest, true);
        assert_eq!(json["channel"], "nightly");
        assert!(json["pinned"].is_null());

        let played_pinned = test_instance(Some("v0.2.97"), played_at);
        let text = instance_line(&played_pinned, false);
        assert!(
            text.contains("  v0.2.97") && text.contains("played"),
            "unexpected text: {text}"
        );
        assert!(!text.contains("not played yet"), "unexpected text: {text}");
        let json = instance_json(&played_pinned, false);
        assert_eq!(json["channel"], "nightly");
        assert_eq!(json["pinned"], "v0.2.97");

        let mut java = test_instance(None, None);
        java.java = Some(instances::JavaGame {
            minecraft: "1.21.4".into(),
            ..Default::default()
        });
        let text = instance_line(&java, false);
        assert!(
            text.contains("Minecraft 1.21.4 (Java Edition)"),
            "unexpected text: {text}"
        );
        let json = instance_json(&java, false);
        assert!(json["channel"].is_null());
        assert!(json["pinned"].is_null());

        // A Java-switched instance can retain its old pinned version: the
        // version field stays, but it is dormant (no channel, no pin).
        let mut dormant = test_instance(Some("v0.2.97"), None);
        dormant.java = java.java.clone();
        let text = instance_line(&dormant, false);
        assert!(
            text.contains("Minecraft 1.21.4 (Java Edition)"),
            "unexpected text: {text}"
        );
        let json = instance_json(&dormant, false);
        assert_eq!(json["version"], "v0.2.97");
        assert!(json["channel"].is_null());
        assert!(json["pinned"].is_null());
    }
}
