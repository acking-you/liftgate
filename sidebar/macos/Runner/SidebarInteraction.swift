import Cocoa
import FlutterMacOS

/// Only observe changes of the drag pasteboard during a primary-button
/// gesture. desktop_drop owns the drag destination and reads paths on drop.
final class SidebarInteraction {
  private let channel: FlutterMethodChannel
  private var monitor: Any?
  private var tracking: Timer?
  private let drag = NSPasteboard(name: .drag)
  private var generation = 0
  private var visible = false

  init(_ controller: FlutterViewController, window: MainFlutterWindow) {
    channel = FlutterMethodChannel(name: "liftgate/sidebar/interaction",
                                   binaryMessenger: controller.engine.binaryMessenger)
    channel.setMethodCallHandler { [weak self, weak window] call, reply in
      switch call.method {
      case "sessionActive":
        let state = CGSessionCopyCurrentDictionary() as? [String: Any]
        reply(state?["kCGSSessionOnConsoleKey"] as? Bool == true &&
              state?["CGSSessionScreenIsLocked"] as? Bool != true)
        return
      case "watch":
        guard self?.watch(call.arguments as? Bool == true) == true else {
          reply(FlutterError(code: "drag_unavailable", message: "Drag monitor unavailable", details: nil))
          return
        }
      case "focus":
        window?.activateForInput()
      default:
        reply(FlutterMethodNotImplemented)
        return
      }
      reply(nil)
    }
  }

  private func watch(_ enabled: Bool) -> Bool {
    if enabled && monitor != nil { return true }
    if let monitor { NSEvent.removeMonitor(monitor) }
    monitor = nil
    stop()
    guard enabled else { return true }
    monitor = NSEvent.addGlobalMonitorForEvents(matching: [.leftMouseDown, .leftMouseDragged]) {
      [weak self] event in
      guard let self else { return }
      if event.type == .leftMouseDown || self.tracking == nil { self.track() }
    }
    return monitor != nil
  }

  private func track() {
    stop()
    generation = drag.changeCount
    let timer = Timer(timeInterval: 0.05, repeats: true) { [weak self] _ in
      guard let self else { return }
      guard NSEvent.pressedMouseButtons & 1 != 0 else { self.stop(); return }
      guard self.drag.changeCount != self.generation else { return }
      self.generation = self.drag.changeCount
      self.show(self.drag.availableType(from: [PermissionPanel.dragType, .fileURL]) == .fileURL)
    }
    tracking = timer
    RunLoop.main.add(timer, forMode: .common)
  }

  private func stop() {
    tracking?.invalidate()
    tracking = nil
    show(false)
  }

  private func show(_ enabled: Bool) {
    guard enabled != visible else { return }
    visible = enabled
    channel.invokeMethod("drag", arguments: enabled)
  }

  deinit {
    if let monitor { NSEvent.removeMonitor(monitor) }
    tracking?.invalidate()
    channel.setMethodCallHandler(nil)
  }
}
