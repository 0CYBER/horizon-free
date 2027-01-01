# Third-party code in the iOS layer

The repository's own notices are in `../THIRD_PARTY_NOTICES.md`; this file covers only what the
iOS port adds under `ios/`.

## The iOS port by Raymon82777

`ios/rust/horizon-ios`, the changes to `ios/rust/winit` and
`crates/horizon-client/src/game/interface/touch_input.rs` come from
[Raymon82777's iOS port of Horizon](https://github.com/Raymon82777/horizon/tree/ios-main), adapted to
the current game. It is a fork of Horizon under the same licence (`../LICENSE`).

## winit

`ios/rust/winit` (the crate `horizon-winit-ios`) is the iOS part of
[winit](https://github.com/rust-windowing/winit) 0.30.13 by the winit contributors. Only iOS builds
use it; every other platform uses winit from crates.io. The other platforms' code, the docs, tests
and examples are left out, so `Cargo.toml` and the two `mod.rs` files that list platforms are
shorter. The remaining files are upstream's but for an embedded mode in `src/platform_impl/ios`:

- `event_loop.rs`: when the host app already runs `UIApplicationMain`, `EventLoop::run` replays the
  launch and keeps the main run loop turning instead of starting one. Focus follows the app.
- `window.rs`: windows attach to the app's active `UIWindowScene`, which the iOS 27 SDK requires.
  `safe_area_size` (also in `src/platform/ios.rs`) says how much of the screen nothing covers.
- `app_state.rs`: `ActiveEventLoop::exit`, which winit ignores on iOS, ends the loop and the process.
- `view.rs`: the keyboard's keys, text and Hide and Esc buttons.

To see the exact changes, compare the folder with the `winit` 0.30.13 crate. winit's own scene
support ([rust-windowing/winit#4888](https://github.com/rust-windowing/winit/pull/4888)) is for its
next major version; drop this folder once a release the game uses covers the list above. It is
licensed under Apache-2.0 (`LICENSE` in that folder).
