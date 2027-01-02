# One Horizon launcher for desktop, Android, iOS and web

The goal is to use the existing Rust launcher on all four platforms. A player should
be able to sign in, prepare an instance, play a world and reopen it after restarting
the app or browser. Desktop is the reference for that flow.

This roadmap proposes an order for the work. The linked issues and pull requests
track progress. New platform crates and contracts still need separate
[design approval](design/mod-first.md).

## Status as of 1 January 2027

| Platform | In Horizon | Work outside main |
| --- | --- | --- |
| Desktop | The [launcher](../launcher/README.md) manages accounts, instances, downloads and game startup. | Check that changes for smaller screens preserve desktop behaviour. |
| [Android](https://github.com/horizon-rust/horizon/issues/31112) | [Touch gameplay and menus](https://github.com/horizon-rust/horizon/issues/31015) and the [Android launcher backend](https://github.com/horizon-rust/horizon/pull/31114) have landed. | The [standalone APK](https://github.com/horizon-rust/horizon/pull/31117) brings the launcher and game together. |
| [iOS](https://github.com/horizon-rust/horizon/issues/28934) | The [simulator app](https://github.com/horizon-rust/horizon/pull/28939) runs the game with touch controls and saves on suspension. It also [loads WebAssembly mods](https://github.com/horizon-rust/horizon/pull/32784) and [keeps sign-ins](https://github.com/horizon-rust/horizon/pull/32786). A contributor [reports it running on an iPhone](https://github.com/horizon-rust/horizon/issues/28934). | The [iPhone launcher](https://github.com/horizon-rust/horizon/pull/31603) opens the shared UI. Sign-in and starting the game from it are separate steps. [Writing logs and crash reports](https://github.com/horizon-rust/horizon/issues/32832) fails in the app sandbox. |
| [Web](https://github.com/horizon-rust/horizon/issues/4153) | The [browser example](browser-status.md) checks server status and ping. | [PointOfPressure’s web port](https://github.com/PointOfPressure/horizon/tree/web-port) runs the game as WebAssembly with its own browser launcher. |

## Shared launcher work

Keep the same pages and logic for accounts, instances, settings, mod discovery and
Play. Let each platform handle its window, sign-in callback, storage and game
startup. For example, Play can start a desktop process, enter the embedded game
on a phone or start WebAssembly in a browser. Only offer actions that the target
can perform.

Three things can proceed in parallel before all the ports are ready.

1. **Make the existing pages usable on a phone.** Review the [narrow layout and
   touch editor](https://github.com/horizon-rust/horizon/pull/31116) independently
   of APK packaging. Check the instance drawer, settings and dialogs at phone
   width, then resize back to desktop width without losing the selection.
2. **Finish the iOS launcher.** Review the [iPhone launcher](https://github.com/horizon-rust/horizon/pull/31603),
   which updates GPUI Fast and has to keep the [Linux X11 fix](https://github.com/horizon-rust/horizon/pull/30390).
   Verify an uncomposited X11 desktop and the iPhone simulator against the same
   dependency revision.
3. **Prove the shared UI works on the web.** Use the [GPUI web backend](https://github.com/horizon-rust/gpui-fast/tree/main/crates/gpui_web)
   to render Horizon’s instance page in a browser. Select an instance, open
   Settings and return. Record which native dependencies block this flow before
   changing the rest of the launcher.

## From each port to a playable preview

### Android

Land the [engine and platform changes](https://github.com/horizon-rust/horizon/pull/31113)
before the [game library and on-device setup](https://github.com/horizon-rust/horizon/pull/31115).
Combine those with the narrow layout in the APK. Finish [touch input](https://github.com/horizon-rust/horizon/issues/31015)
and verify the phone keyboard, Back button and app switching. Leave on-device
native mod builds out of the first port. They need their own design.

**Preview check.** Install a signed APK on a clean phone and complete the whole
flow without a PC. Make a visible change to the world, background the game and
return to it. Check the change, then update the APK and reopen the same world.
Confirm that the change, the instance and the touch layout survive.

### iOS

Connect the launcher’s Play action to the [game library](../ios/rust/horizon-ios/).
Complete sign-in and resource preparation inside the app sandbox. Verify touch
input, keyboard placement and background saving on a physical iPhone and iPad
before distributing a signed preview.

**Preview check.** Start a world from the launcher, make a visible change and
send the app to the background. After the save completes, terminate the app and
reopen the world. Confirm the change survived and check that quitting the game
returns to the launcher.

### Web

Keep the fork usable while bringing its [porting changes](https://github.com/PointOfPressure/horizon/blob/web-port/docs/web-upstream-edits.md)
upstream in small pull requests. Start with clocks, files, scheduling, blocking
waits and HTTP. Add a WebAssembly build check early, then bring over rendering,
the browser entry point and resource preparation. Test in a browser as each
part lands because some unsupported operations compile and fail only at runtime.

Once the shared launcher page works, connect it to the browser game. Preserve
existing browser worlds when changing storage or hosting, with an export and
import path for moves between origins. Keep the fork’s launcher available until
the replacement can complete the same flow. Review multiplayer relay operation
and hosting separately from local world support.

**Preview check.** Start in a fresh browser profile, play a world, quit to the
shared launcher and reload the page. Reopen the world and verify an edit survived.
Export it and restore it in a second profile.

## Checks before publishing a preview

- Exercise [Microsoft sign-in and ownership checks](microsoft-account.md) and
  [resource preparation](launcher-preparation.md) from a clean install. Check
  cancellation and retry. Distribute no Minecraft assets with the app or site.
- Run desktop regression checks and build the affected targets in CI. Package
  the APK, launch the iOS simulator app and run a browser smoke test on a schedule.
- Record the build, device or browser version and result of each preview check.
  Publish known limitations, including unsupported mod types, alongside the build.
