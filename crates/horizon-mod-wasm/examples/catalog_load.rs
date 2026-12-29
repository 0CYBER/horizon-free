//! Load an installed package through the game loader in a disposable CI container.
//! The caller supplies exactly one installation and the game's own shared std.
use horizon_mod_package::{
    Manifest,
    dependencies::{Overrides, resolve_manifests},
    manifest::Side,
    mod_list,
    selection::LaunchArguments,
};
use horizon_mod_wasm::{Refusal, compile_child, load_installed};
use serde_json::json;

fn main() {
    if let Some(code) = compile_child(std::env::args_os().skip(1)) {
        std::process::exit(code);
    }
    horizon_guest_stack::run_on_guest_stack(load);
}

fn load() {
    let id = std::env::args().nth(1).expect("requested package id");
    let cwd = std::env::current_dir().unwrap();
    let launch = LaunchArguments::parse(std::iter::empty(), &cwd, &cwd, None).unwrap();
    let (loaded, reads) = load_installed(&launch, &cwd, &[], &[], &[]);
    let result = if let Some((_, why)) = loaded.refused.iter().find(|(name, _)| name == &id) {
        let status = match why {
            Refusal::Layout { .. } | Refusal::Call { .. } | Refusal::Denied { .. } => "failed",
            Refusal::Runtime(detail) if detail.contains("which no earlier member has") => "failed",
            _ => "unavailable",
        };
        // The loader may return the same refusal for every linked member.
        // Keep the requested installation as the unit of comparison.
        let affected: Vec<_> = loaded
            .refused
            .iter()
            .filter(|(_, reason)| reason == why)
            .map(|(name, _)| name.as_str())
            .collect();
        let diagnostic = if affected.len() > 1 {
            format!("shared refusal ({}): {why}", affected.join(", "))
        } else {
            why.to_string()
        };
        json!({"id":id,"status":status,"diagnostic":diagnostic.chars().take(1000).collect::<String>()})
    } else {
        // The worker stages only enabled packages. A native dependency without
        // a running library cannot prove that the Wasm installation works.
        let paths = horizon_mod_package::find(&cwd.join(mod_list::DIR));
        let content = paths
            .iter()
            .filter_map(|path| reads.get(path)?.ok())
            .map(|p| &p.manifest)
            .filter(|m| {
                m.wasm.is_none()
                    && m.native.is_none()
                    && !loaded.refused.iter().any(|(name, _)| name == &m.id)
            });
        let manifests: Vec<_> = loaded.manifests().chain(content).collect();
        outcome(&id, &manifests, launch.installation_side())
    };
    println!("{result}");
}

pub(crate) fn outcome(id: &str, manifests: &[&Manifest], side: Side) -> serde_json::Value {
    if !manifests.iter().any(|m| m.id == id && m.wasm.is_some()) {
        return json!({"id":id,"status":"unavailable","diagnostic":"package absent from loaded manifests"});
    }
    if let Err(error) = resolve_manifests(manifests, side, &Overrides::default()) {
        return json!({"id":id,"status":"unavailable","diagnostic":error.to_string().chars().take(500).collect::<String>()});
    }
    json!({"id":id,"status":"built","diagnostic":""})
}
