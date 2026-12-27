import Cocoa
import FlutterMacOS

@main
class AppDelegate: FlutterAppDelegate {
  override func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
    // The status item and shortcut must survive hiding the last window.
    return false
  }

  override func applicationWillTerminate(_ notification: Notification) {
    // Finder and system termination can bypass the Flutter tray quit action.
    if let library = Bundle.main.privateFrameworksURL?.appendingPathComponent("libliftgate_sidebar_ffi.dylib"),
       let handle = dlopen(library.path, RTLD_NOLOAD | RTLD_LAZY) {
      defer { dlclose(handle) }
      if let fn = dlsym(handle, "liftgate_sidebar_shutdown_v1") {
        unsafeBitCast(fn, to: (@convention(c) () -> Void).self)()
      }
    }
  }

  override func applicationSupportsSecureRestorableState(_ app: NSApplication) -> Bool {
    return true
  }
}
