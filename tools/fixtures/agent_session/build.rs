//! A fixture embedding the game needs the same guest stack as an SDK build.
#[path = "../../../packaging/executable_link.rs"]
mod executable_link;

fn main() {
    // With no input declared, Cargo reruns this when the package's newest file date differs at all
    // (testbox.yml gives files the newer of two build folders' dates).
    println!("cargo:rerun-if-changed=build.rs");
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap();
    let env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    for option in executable_link::arguments(&os, &env) {
        println!("cargo:rustc-link-arg={option}");
    }
}
