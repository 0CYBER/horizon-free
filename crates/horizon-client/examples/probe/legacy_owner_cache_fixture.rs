//! Loads a wolf from NBT with a legacy `Owner` name the way the integrated server resolves it
//! (`convertMobOwnerIfNecessary` over the usercache.json loaded at world open, then this
//! session's joiners ahead of it, then the offline player) and prints `<name>\t<uuid>` per
//! query, for the query/join operations in the cases file: the Rust side of
//! `VanillaLegacyOwnerCacheOracle` (tools/test_legacy_owner_cache_parity.py).
//!
//! usage: legacy_owner_cache_fixture RESOURCES USERCACHE CASES OUTPUT
use horizon_client::{entity_nbt, mobs::MobTypes, save};
use horizon_protocol::crypto::uuid_string;
use horizon_server_files::user_cache::UserCache;
use serde_json::Value;
use std::{
    fmt::Write as _,
    fs,
    path::Path,
    sync::{Arc, Mutex},
};

/// The usercache.json this probe loaded, as `load_integrated_user_cache` installs it: the fn
/// `save::install_legacy_owner_cache` reads a legacy owner name through.
static CACHE: Mutex<Option<UserCache>> = Mutex::new(None);

fn legacy_owner_cache(name: &str) -> Option<u128> {
    CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .and_then(|cache| cache.find_by_name(name))
        .map(|user| user.id)
}

pub fn main() -> horizon_client::Result<()> {
    let args: Vec<String> = crate::args().collect();
    let usage = "usage: legacy_owner_cache_fixture RESOURCES USERCACHE CASES OUTPUT";
    let root = Path::new(args.get(1).ok_or(usage)?);
    let usercache = Path::new(args.get(2).ok_or(usage)?);
    let cases = fs::read_to_string(args.get(3).ok_or(usage)?)?;
    let types = MobTypes::load(root)?;
    let mobs: std::collections::HashMap<_, _> = types
        .types
        .iter()
        .map(|(k, v)| (k.clone(), Arc::new(v.clone())))
        .collect();
    let (cache, _warnings) = UserCache::load(usercache);
    *CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(cache);
    save::install_legacy_owner_cache(legacy_owner_cache);
    let mut out = String::new();
    for line in cases.lines().filter(|l| !l.trim().is_empty()) {
        let case: Value = serde_json::from_str(line)?;
        if case["t"].as_str() == Some("join") {
            let uuid = case["uuid"].as_str().unwrap_or_default().replace('-', "");
            let id = u128::from_str_radix(&uuid, 16).map_err(|_| "join uuid")?;
            save::note_known_player(case["name"].as_str().unwrap_or_default(), id);
            continue;
        }
        let owner = case["owner"].as_str().unwrap_or_default();
        let snbt = format!(r#"{{id:"minecraft:wolf",Pos:[4.5d,220.0d,4.5d],Owner:"{owner}"}}"#);
        let (tag, _) = horizon_core::nbt::parse_snbt(&snbt)?;
        let wolf = entity_nbt::mob_from_nbt(&tag, &mobs, 1, None).ok_or("wolf")?;
        let uuid = wolf
            .extra
            .owner
            .map(horizon_client::lan::playerdata::ints_uuid)
            .map_or_else(|| "null".to_owned(), uuid_string);
        let _ = writeln!(out, "{owner}\t{uuid}");
    }
    fs::write(args.get(4).ok_or(usage)?, out)?;
    Ok(())
}
