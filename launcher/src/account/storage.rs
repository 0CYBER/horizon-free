//! An explicit, per-account exception to hand-back. Keep the choice inside the
//! sealed entry, so removing the sign-in removes consent too. A setting copied
//! into settings.json must never cause a keyring export.
use super::*;
use crate::i18n::tr;

const KEEP: &str = "keep_in_file";

pub(super) fn kept(text: &str) -> bool {
    serde_json::from_str::<Value>(text).is_ok_and(|value| value[KEEP] == true)
}

pub(super) fn marked(text: &str, keep: bool) -> Result<String, String> {
    let damaged = || tr("Could not read the saved sign-in. Sign in again.").to_string();
    let mut value =
        serde_json::from_str::<serde_json::Map<String, Value>>(text).map_err(|_| damaged())?;
    if keep {
        value.insert(KEEP.into(), Value::Bool(true));
    } else {
        value.remove(KEEP);
    }
    Ok(Value::Object(value).to_string())
}

#[cfg(any(test, target_os = "linux"))]
impl Layered {
    /// Hold the same operation lock as Play, refresh and sign-out, then the
    /// hand-back lock. Never hold the file lock over a wallet prompt.
    pub(super) fn choose(&self, uuid: &str, keep: bool, path: &Path) -> Result<(), String> {
        let _operation = session::lock(self)?;
        if uuid.len() != 32
            || !uuid.bytes().all(|b| b.is_ascii_hexdigit())
            || !Accounts::read_from(path)?
                .accounts
                .iter()
                .any(|a| a.uuid == uuid)
        {
            return Err(tr("That account isn't signed in.").into());
        }
        self.keychain_writes(|| {
            let before = self.file.entry(uuid)?;
            let unavailable = || tr("Unlock the desktop keyring and reopen Horizon to change sign-in storage.").to_string();
            if keep {
                let text = match before {
                    Some(text) => text,
                    None => self.ask(|wallet| wallet.get(uuid)).map_err(|_| unavailable())?
                        .ok_or_else(unavailable)?,
                };
                if serde_json::from_str::<Secrets>(&text).is_err() {
                    return Err(tr("Could not read the saved sign-in. Sign in again.").into());
                }
                // Publish before removing the old copy. The file always wins,
                // even if the wallet is locked or the process stops here.
                self.park(uuid, &marked(&text, true)?)?;
                if self.ask(|wallet| wallet.delete(uuid)).is_err() {
                    return Err(tr("Saved for Game Mode. The keyring was unavailable and may still hold an older copy.").into());
                }
            } else if let Some(text) = before {
                if text == SIGNED_OUT {
                    return Err(tr("That account isn't signed in.").into());
                }
                let secret = marked(&text, false)?;
                self.ask(|wallet| wallet.set(uuid, &secret)).map_err(|_| unavailable())?;
                self.unpark(uuid, Some(text))?;
            }
            Ok(())
        })
    }
}
