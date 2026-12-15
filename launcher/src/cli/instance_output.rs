use super::*;

fn channel_label(channel: instances::Channel) -> &'static str {
    match channel {
        instances::Channel::Stable => tr("Stable"),
        instances::Channel::Nightly => tr("Nightly"),
    }
}

pub(super) fn instance_json(i: &instances::Instance, selected: bool) -> serde_json::Value {
    let channel = i.java.is_none().then_some(i.channel);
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
        (None, None, true) => format!(
            "  {}",
            trf(
                "follows the newest {channel} build",
                &[("channel", channel_label(i.channel))]
            )
        ),
        (None, None, false) => format!(
            "  {}",
            trf(
                "not played yet; follows the newest {channel} build",
                &[("channel", channel_label(i.channel))]
            )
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

#[cfg(test)]
mod tests {
    use super::*;

    fn test_instance(
        channel: instances::Channel,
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
            channel,
            native_profile: Default::default(),
            played: std::time::Duration::from_secs(if last_played.is_some() { 3600 } else { 0 }),
            last_played,
            launch: Default::default(),
            java: None,
        }
    }

    #[test]
    fn unplayed_channel_instance_names_channel_in_text_and_json() {
        let nightly = test_instance(instances::Channel::Nightly, None, None);
        let text = instance_line(&nightly, true);
        assert!(
            text.contains("not played yet; follows the newest Nightly build"),
            "unexpected text: {text}"
        );
        let json = instance_json(&nightly, true);
        assert_eq!(json["channel"], "nightly");
        assert!(json["pinned"].is_null());

        let stable = test_instance(instances::Channel::Stable, None, None);
        let text = instance_line(&stable, false);
        assert!(
            text.contains("not played yet; follows the newest Stable build"),
            "unexpected text: {text}"
        );
        let json = instance_json(&stable, false);
        assert_eq!(json["channel"], "stable");
        assert!(json["pinned"].is_null());
    }

    #[test]
    fn unplayed_pinned_instance_names_pinned_build_in_text_and_json() {
        let pinned = test_instance(instances::Channel::Stable, Some("v0.2.97"), None);
        let text = instance_line(&pinned, false);
        assert!(
            text.contains("not played yet; stays on v0.2.97"),
            "unexpected text: {text}"
        );
        let json = instance_json(&pinned, false);
        assert_eq!(json["channel"], "stable");
        assert_eq!(json["pinned"], "v0.2.97");
    }

    #[test]
    fn played_and_java_instances_keep_expected_text_and_json() {
        let played_at = Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000));

        let played_channel = test_instance(instances::Channel::Nightly, None, played_at);
        let text = instance_line(&played_channel, true);
        assert!(
            text.contains("follows the newest Nightly build") && text.contains("played"),
            "unexpected text: {text}"
        );
        assert!(!text.contains("not played yet"), "unexpected text: {text}");
        let json = instance_json(&played_channel, true);
        assert_eq!(json["channel"], "nightly");
        assert!(json["pinned"].is_null());

        let played_pinned = test_instance(instances::Channel::Stable, Some("v0.2.97"), played_at);
        let text = instance_line(&played_pinned, false);
        assert!(
            text.contains("  v0.2.97") && text.contains("played"),
            "unexpected text: {text}"
        );
        assert!(!text.contains("not played yet"), "unexpected text: {text}");
        let json = instance_json(&played_pinned, false);
        assert_eq!(json["channel"], "stable");
        assert_eq!(json["pinned"], "v0.2.97");

        let mut java = test_instance(instances::Channel::Nightly, None, None);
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
        let mut dormant = test_instance(instances::Channel::Stable, Some("v0.2.97"), None);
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
