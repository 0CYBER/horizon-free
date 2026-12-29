//! A fixture embedding the game needs the same guest stack as an SDK build.
#[path = "../../../packaging/executable_link.rs"]
mod executable_link;

fn main() {
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap();
    let env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    for option in executable_link::arguments(&os, &env) {
        println!("cargo:rustc-link-arg={option}");
    }
}
