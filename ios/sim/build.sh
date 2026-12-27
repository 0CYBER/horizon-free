#!/bin/sh
# Builds the game for the iOS Simulator inside the smallest host app (Host.swift):
# target/ios-sim/HorizonSim.app. No Xcode project, signing or team needed. Install and start it with
#   xcrun simctl install booted target/ios-sim/HorizonSim.app
#   xcrun simctl launch --console-pty booted dev.horizon.sim --resources DIR --home . --game-dir .
set -eu
root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"
[ -n "${DEVELOPER_DIR:-}" ] || export DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer
export IPHONEOS_DEPLOYMENT_TARGET=17.0
cargo build --profile fast -p horizon-ios --target aarch64-apple-ios-sim --target-dir "$root/target"

app="$root/target/ios-sim/HorizonSim.app"
rm -rf "$app"
mkdir -p "$app/Frameworks"
cp ios/sim/Info.plist "$app/Info.plist"
cp target/aarch64-apple-ios-sim/fast/libhorizon_ios.dylib "$app/Frameworks/"
install_name_tool -id @rpath/libhorizon_ios.dylib "$app/Frameworks/libhorizon_ios.dylib"
# The game runs on the main thread, whose stack iOS makes 1 MiB unless the app asks for more.
xcrun --sdk iphonesimulator swiftc -parse-as-library -O -target arm64-apple-ios17.0-simulator \
    ios/sim/Host.swift "$app/Frameworks/libhorizon_ios.dylib" -o "$app/HorizonSim" \
    -Xlinker -rpath -Xlinker @executable_path/Frameworks -Xlinker -stack_size -Xlinker 0x4000000
codesign --force --sign - "$app/Frameworks/libhorizon_ios.dylib"
codesign --force --sign - "$app"
echo "$app"
