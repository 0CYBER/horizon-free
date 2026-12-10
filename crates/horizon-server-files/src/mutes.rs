//! The dedicated server's mutes ([docs/mutes.md]): who may not chat, until when, kept in a file beside
//! server.properties so that they outlive a restart. Vanilla has no mutes. The file keeps the name it had
//! when the built-in chat filter wrote it, so that existing mutes still hold.
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

/// The mutes file, beside server.properties.
pub const MUTES_FILE: &str = "chat-filter-mutes.json";

/// A player's mute, as the file keeps it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Mute {
    pub uuid: String,
    pub name: String,
    /// Epoch milliseconds; `None`: until `/unmute`.
    pub until: Option<i64>,
    /// Who muted: an operator's name or `Server` (the console).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl Mute {
    pub fn active(&self, now: i64) -> bool {
        self.until.is_none_or(|until| now < until)
    }
}

#[derive(Default, Serialize, Deserialize)]
struct MutesFile {
    mutes: Vec<Mute>,
}

/// The mutes, saved to their file at every change.
#[derive(Debug)]
pub struct MuteList {
    pub file: PathBuf,
    mutes: HashMap<u128, Mute>,
}

impl MuteList {
    pub fn new(file: impl Into<PathBuf>) -> Self {
        Self {
            file: file.into(),
            mutes: HashMap::new(),
        }
    }

    /// Reads the file; a missing one holds no mutes.
    pub fn load(&mut self) -> Result<(), String> {
        let text = match std::fs::read_to_string(&self.file) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.to_string()),
        };
        let saved: MutesFile = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        self.mutes = saved
            .mutes
            .into_iter()
            .filter_map(
                |m| match u128::from_str_radix(&m.uuid.replace('-', ""), 16) {
                    Ok(uuid) => Some((uuid, m)),
                    Err(_) => {
                        // The next save writes the file without it.
                        log::warn!(
                            "Dropping the mute of {} from {}: {:?} is not a uuid",
                            m.name,
                            self.file.display(),
                            m.uuid
                        );
                        None
                    }
                },
            )
            .collect();
        Ok(())
    }

    /// The player's mute, if they are muted at `now`.
    pub fn get(&self, uuid: u128, now: i64) -> Option<&Mute> {
        self.mutes.get(&uuid).filter(|m| m.active(now))
    }

    /// The mutes in force at `now`, by name.
    pub fn active(&self, now: i64) -> Vec<&Mute> {
        let mut mutes: Vec<&Mute> = self.mutes.values().filter(|m| m.active(now)).collect();
        mutes.sort_by(|a, b| a.name.cmp(&b.name));
        mutes
    }

    /// Mutes the player (`until` `None`: until `/unmute`), replacing their mute.
    pub fn mute(
        &mut self,
        uuid: u128,
        name: &str,
        until: Option<i64>,
        by: &str,
        reason: Option<String>,
    ) {
        let h = format!("{uuid:032x}");
        self.mutes.insert(
            uuid,
            Mute {
                uuid: format!(
                    "{}-{}-{}-{}-{}",
                    &h[..8],
                    &h[8..12],
                    &h[12..16],
                    &h[16..20],
                    &h[20..]
                ),
                name: name.to_owned(),
                until,
                by: Some(by.to_owned()),
                reason,
            },
        );
        self.save();
    }

    /// Lifts a player's mute, by name; the name as muted, if they were.
    pub fn unmute(&mut self, name: &str) -> Option<String> {
        let uuid = *self
            .mutes
            .iter()
            .find(|(_, m)| m.name.eq_ignore_ascii_case(name))?
            .0;
        let mute = self.mutes.remove(&uuid)?;
        self.save();
        Some(mute.name)
    }

    /// Drops the mutes that have ended and writes the rest.
    fn save(&mut self) {
        let now = crate::duration::now_millis();
        self.mutes.retain(|_, m| m.active(now));
        let mut mutes: Vec<Mute> = self.mutes.values().cloned().collect();
        mutes.sort_by(|a, b| a.name.cmp(&b.name));
        let written = serde_json::to_string_pretty(&MutesFile { mutes })
            .map_err(std::io::Error::from)
            .and_then(|text| crate::durable::write(&self.file, text.as_bytes()));
        if let Err(e) = written {
            log::warn!("Couldn't save {}: {e}", self.file.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_filters_mutes_file_still_holds_and_a_mute_outlives_a_restart() {
        let dir = crate::durable::scratch_dir("mutes");
        let file = dir.join(MUTES_FILE);
        // As the built-in chat filter wrote its own mutes: no `by`, no `reason`.
        std::fs::write(
            &file,
            r#"{"mutes":[{"uuid":"00000000-0000-0000-0000-000000000007","name":"Ann","until":null}]}"#,
        )
        .unwrap();
        let now = crate::duration::now_millis();
        let mut mutes = MuteList::new(&file);
        mutes.load().unwrap();
        assert_eq!(mutes.get(7, now).unwrap().name, "Ann");
        mutes.mute(8, "Bob", Some(now + 60_000), "Op", Some("spam".into()));
        mutes.mute(9, "Cat", Some(now - 1), "Op", None);

        let mut after = MuteList::new(&file);
        after.load().unwrap();
        let names: Vec<&str> = after.active(now).iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["Ann", "Bob"]);
        assert_eq!(after.get(8, now).unwrap().reason.as_deref(), Some("spam"));
        assert!(after.get(8, now + 60_000).is_none());
        assert_eq!(after.unmute("ann").as_deref(), Some("Ann"));
        assert!(after.get(7, now).is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
