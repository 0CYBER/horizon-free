//! A search can finish in one language and stay open in another. Resolve files and
//! build ids in the worker, but translate the captions when the browser shows them.
use super::*;
use crate::native_mods::{fit::NoFit, sdk_cache};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Build(String);

impl Build {
    pub(super) fn read(commit: &str) -> Self {
        Self(sdk_cache::nightly_of(commit).unwrap_or_else(|| commit.chars().take(7).collect()))
    }

    pub(super) fn label(&self) -> String {
        sdk_cache::nightly_name(&self.0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Native(Build),
    Unknown,
    Mod(String),
    Content(String),
    Shader(String),
}

impl Target {
    pub fn label(&self) -> String {
        match self {
            Self::Native(build) => trf("Built for {build}", &[("build", &build.label())]),
            Self::Unknown => tr("Unknown build").to_owned(),
            Self::Mod(api) => trf("Mod API {api}", &[("api", api)]),
            Self::Content(api) => trf("Built for content API {api}", &[("api", api)]),
            Self::Shader(api) => trf("Shader API {api}", &[("api", api)]),
        }
    }
}

pub(super) enum Line {
    Author(Option<String>),
    Signed(bool),
    Native,
    Capability(&'static str),
    LogOnly,
    Target(Target),
    Fallback(String, fit::Verdict),
    Incompatible(Box<NoFit>),
}

impl Line {
    pub(super) fn text(&self) -> String {
        match self {
            Self::Author(None) => tr("Made by Horizon").to_owned(),
            Self::Author(Some(authors)) => trf(
                "Made by {authors}, not by the Horizon project",
                &[("authors", authors)],
            ),
            Self::Signed(true) => tr("Signed by its author: Horizon checks it really is theirs").to_owned(),
            Self::Signed(false) => tr(
                "Not signed by its author: Horizon checks the download arrives complete and unchanged",
            ).to_owned(),
            Self::Native => tr(
                "Native code: it is built into the game and runs with full access to your computer. Its source was reviewed before it was listed",
            ).to_owned(),
            Self::Capability(what) => trf("May {what}", &[("what", tr(what))]),
            Self::LogOnly => tr("Asks for nothing beyond its own log").to_owned(),
            Self::Target(target) => target.label(),
            Self::Fallback(version, verdict) => {
                let line = match verdict {
                    fit::Verdict::Untested => "Installs {version}, the newest version that may work with this game",
                    _ => "Installs {version}, the newest version that fits this game",
                };
                trf(line, &[("version", version)])
            }
            Self::Incompatible(reason) => reason.text(),
        }
    }
}
