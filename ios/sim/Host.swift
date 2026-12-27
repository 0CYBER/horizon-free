import UIKit

/// The smallest app that can host the game, for the iOS Simulator (ios/sim/run.sh). It does what the
/// launcher's Play does: a UIScene app whose main thread calls `horizon_ios_run`. The launch arguments
/// go to the game as they are.
@_silgen_name("horizon_ios_run")
func horizon_ios_run(_ argc: Int32, _ argv: UnsafePointer<UnsafePointer<CChar>?>?) -> Never

@main
final class AppDelegate: UIResponder, UIApplicationDelegate {
    func application(
        _: UIApplication, configurationForConnecting session: UISceneSession,
        options _: UIScene.ConnectionOptions
    ) -> UISceneConfiguration {
        let configuration = UISceneConfiguration(name: nil, sessionRole: session.role)
        configuration.delegateClass = SceneDelegate.self
        return configuration
    }
}

final class SceneDelegate: UIResponder, UIWindowSceneDelegate {
    private static var started = false

    func sceneDidBecomeActive(_: UIScene) {
        guard !Self.started else { return }
        Self.started = true
        let documents = FileManager.default.urls(for: .documentDirectory, in: .userDomainMask)[0]
        // The game's relative paths resolve here.
        FileManager.default.changeCurrentDirectoryPath(documents.path)
        let arguments = Array(CommandLine.arguments.dropFirst())
        // Outside UIKit's own callout: the game turns the main run loop itself and never returns.
        CFRunLoopPerformBlock(CFRunLoopGetMain(), CFRunLoopMode.defaultMode.rawValue) {
            let pointers = arguments.map { UnsafePointer(strdup($0)) }
            pointers.withUnsafeBufferPointer { horizon_ios_run(Int32($0.count), $0.baseAddress) }
        }
        CFRunLoopWakeUp(CFRunLoopGetMain())
    }
}
