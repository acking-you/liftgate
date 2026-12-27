import Cocoa
import FlutterMacOS

final class MainFlutterWindow: NSWindow {
  // A borderless NSWindow normally rejects keyboard focus and blur events.
  override var canBecomeKey: Bool { true }
  override var canBecomeMain: Bool { true }

  override func awakeFromNib() {
    let controller = FlutterViewController()
    controller.backgroundColor = .clear
    styleMask = .borderless
    isOpaque = false
    isRestorable = false
    isMovable = false
    hasShadow = false
    backgroundColor = .clear
    level = .floating
    collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .stationary]
    contentViewController = controller
    RegisterGeneratedPlugins(registry: controller)
    super.awakeFromNib()
    // Flutter starts its engine when the view first appears. Order the clear
    // host without making it key, before Dart positions and paints the pill.
    orderFrontRegardless()
  }
}
