#[expect(dead_code, reason = "tests skip the example CLI")]
#[path = "../examples/catalog_load.rs"]
mod worker;

use horizon_mod_package::{Manifest, manifest::Side};
use serde_json::json;
use worker::outcome;

#[test]
fn loaded_wasm_still_needs_a_compatible_library() {
    fn guest(id: &str, version: &str, dependencies: serde_json::Value) -> Manifest {
        serde_json::from_value(
            json!({"id":id,"name":id,"version":version,"api":"0.2","capabilities":[],
            "dependencies":dependencies,"wasm":{"sha512":"a".repeat(128),"toolchain":"test"}}),
        )
        .unwrap()
    }
    let app = guest("app", "1.0", json!({"library":"^2"}));
    let old = guest("library", "1.9", json!({}));
    let new = guest("library", "2.1", json!({}));
    let refused = outcome("app", &[&app, &old], Side::Client);
    assert_eq!(refused["status"], "unavailable");
    assert!(refused["diagnostic"].as_str().unwrap().contains("library"));
    assert_eq!(
        outcome("app", &[&app, &new], Side::Client)["status"],
        "built"
    );
}
