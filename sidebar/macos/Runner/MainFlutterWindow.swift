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
    hasShadow = true
    backgroundColor = .clear
    level = .floating
    collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .stationary]
    contentViewController = controller
    RegisterGeneratedPlugins(registry: controller)
    super.awakeFromNib()
    // Keep the Flutter view in place for hit testing. AppKit composites the
    // popover behind it and handles changes to appearance and transparency.
    if let host = controller.view.superview {
      let material = NSVisualEffectView(frame: controller.view.frame)
      material.autoresizingMask = [.width, .height]
      material.blendingMode = .behindWindow
      material.material = .popover
      material.state = .active
      material.wantsLayer = true
      material.layer?.cornerRadius = 16
      material.layer?.masksToBounds = true
      host.addSubview(material, positioned: .below, relativeTo: controller.view)
    }
    // Flutter starts its engine when the view first appears. Order the clear
    // host without making it key, before Dart positions and paints the pill.
    orderFrontRegardless()
  }
}
