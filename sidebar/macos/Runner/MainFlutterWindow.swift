import Cocoa
import FlutterMacOS

final class MainFlutterWindow: NSWindow {
  // A borderless NSWindow normally rejects keyboard focus and blur events.
  override var canBecomeKey: Bool { true }
  override var canBecomeMain: Bool { true }

  // An accessory app can be visible without owning the input context.
  // Activate on an explicit edit, never for a drag preview.
  func activateForInput() {
    if !NSApp.isActive {
      if #available(macOS 14.0, *) {
        NSApp.activate()
      } else {
        NSApp.activate(ignoringOtherApps: true)
      }
    }
    if !isKeyWindow { makeKeyAndOrderFront(nil) }
    // Preserve Flutter's NSTextInputClient and any marked range.
    if firstResponder == nil || firstResponder === self {
      makeFirstResponder(contentViewController?.view)
    }
  }

  // On macOS 27 this borderless host can hit FlutterView but skip its
  // controller's mouseDown/mouseUp. This window contains only a Flutter
  // canvas. Deliver each primary gesture once, including the activating tap.
  override func sendEvent(_ event: NSEvent) {
    if let view = contentViewController as? FlutterViewController {
      switch event.type {
      case .keyDown where event.keyCode == 36 || event.keyCode == 76:
        // An injected or remapped keystroke can carry Shift without a
        // separate flagsChanged event reaching Flutter's HardwareKeyboard.
        if event.modifierFlags.contains(.shift),
           let client = firstResponder as? NSTextInputClient, !client.hasMarkedText() {
          client.insertText("\n", replacementRange: NSRange(location: NSNotFound, length: 0))
          return
        }
      case .scrollWheel:
        // Keep the original phase, momentum and precise trackpad deltas.
        view.scrollWheel(with: event)
        return
      case .leftMouseDown:
        activateForInput()
        view.mouseDown(with: event)
        return
      case .leftMouseDragged:
        view.mouseDragged(with: event)
        return
      case .leftMouseUp:
        view.mouseUp(with: event)
        return
      default: break
      }
    }
    super.sendEvent(event)
  }

  private var actions: DesktopActions?
  private var interaction: SidebarInteraction?

  override func awakeFromNib() {
    let controller = FlutterViewController()
    controller.backgroundColor = .clear
    controller.mouseTrackingMode = .always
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
    actions = DesktopActions(controller)
    interaction = SidebarInteraction(controller, window: self)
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
