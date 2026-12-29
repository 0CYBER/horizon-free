//! The `critical_hit_v2` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// NeoForge's `CriticalHitEvent`: decide whether a damaging melee hit on a
    /// living `target_kind` is critical, before `sweep_attack`. `vanilla_critical`
    /// is the unmodified answer. Set `critical` to force or deny a critical.
    /// A critical normally prevents a sweep. Denying one does not remove the
    /// other sweep requirements, such as being on the ground.
    ///
    /// `HostSide::Client` is the attacking client on an external server. Only
    /// `critical` informs its sweep prediction. Neither it nor `damage_multiplier`
    /// is sent to the server. An integrated attack is heard only on the server.
    /// `HostSide::Server` decides independently and applies `damage_multiplier`
    /// only if the final `critical` is true. In modern combat the initial values
    /// are `vanilla_critical` and 1.5 for a vanilla critical, 1.0 otherwise.
    /// Server-only `critical_hit` listeners run first and their changes carry over.
    /// A mod subscribing to both hooks hears only this one.
    #[notes = r#"## Predicting a critical hit

Use `critical_hit_v2(host, event)` to decide whether a damaging melee hit on a living target is critical before `sweep_attack`. Setting `event.critical` to true prevents the ordinary sword sweep. Setting it to false still leaves checks such as the attacker's charge and footing.

On an external server's attacking client (`HostSide::Client`), only that flag affects sweep prediction. The attack packet carries neither the flag nor the damage multiplier. Integrated play asks only the server for the critical decision.

The server (`HostSide::Server`) decides independently and applies `event.damage_multiplier` only for a critical hit. Listeners implementing just the original `critical_hit` run first on the server. Their changes carry over to `critical_hit_v2`. A mod implementing both hears only `critical_hit_v2`."#]
    #[hook(
        side = "both",
        contract = "listen",
        version = 2,
        replaces = "critical_hit",
        neoforge = "CriticalHitEvent",
        cancellable = false
    )]
    fn critical_hit_v2();
}
