import Cocoa
import ApplicationServices

/// A nonactivating drag source next to System Settings. Only a user gesture
/// places the running bundle on the drag pasteboard, never on the clipboard.
final class PermissionPanel: NSPanel {
  static let dragType = NSPasteboard.PasteboardType("dev.liftgate.sidebar.authorization")

  enum Permission: String {
    case accessibility = "Privacy_Accessibility"
    case screen = "Privacy_ScreenCapture"

    var granted: Bool {
      switch self {
      case .accessibility: return AXIsProcessTrusted()
      case .screen: return CGPreflightScreenCaptureAccess()
      }
    }
  }

  private let badge = AppBadge()
  private var timer: Timer?
  private var deadline = Date.distantPast
  private var permission = Permission.accessibility

  init() {
    super.init(contentRect: NSRect(x: 0, y: 0, width: 372, height: 82),
               styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
    isReleasedWhenClosed = false
    isOpaque = false
    backgroundColor = .clear
    level = .floating
    hidesOnDeactivate = false
    collectionBehavior = [.fullScreenAuxiliary, .canJoinAllSpaces]
    let body = NSVisualEffectView(frame: NSRect(origin: .zero, size: frame.size))
    body.material = .popover
    body.state = .active
    body.wantsLayer = true
    body.layer?.cornerRadius = 16
    body.layer?.masksToBounds = true
    contentView = body
    body.addSubview(badge)
    let close = NSButton(image: NSImage(systemSymbolName: "xmark.circle.fill",
        accessibilityDescription: nil)!, target: self, action: #selector(dismiss))
    close.frame = NSRect(x: 338, y: 48, width: 24, height: 24)
    close.isBordered = false
    close.contentTintColor = .secondaryLabelColor
    body.addSubview(close)
    close.setAccessibilityLabel(NSLocalizedString("Close", comment: ""))
  }

  override var canBecomeKey: Bool { false }
  override var canBecomeMain: Bool { false }

  func present(_ permission: Permission, zh: Bool) -> Bool {
    guard !badge.dragging else { return false }
    dismiss()
    guard let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?\(permission.rawValue)"),
          NSWorkspace.shared.open(url) else { return false }
    if permission.granted { return true }
    self.permission = permission
    badge.setInstructions(zh: zh)
    deadline = Date().addingTimeInterval(120)
    let timer = Timer(timeInterval: 0.18, repeats: true) { [weak self] _ in self?.follow() }
    self.timer = timer
    RunLoop.main.add(timer, forMode: .common)
    follow()
    return true
  }

  @objc private func dismiss() {
    timer?.invalidate()
    timer = nil
    orderOut(nil)
  }

  deinit { timer?.invalidate() }

  private func follow() {
    guard !badge.dragging else { return }
    guard Date() < deadline, !permission.granted else { dismiss(); return }
    guard let app = NSWorkspace.shared.frontmostApplication,
          app.bundleIdentifier == "com.apple.systempreferences",
          let anchor = settingsFrame(pid: app.processIdentifier),
          let screen = NSScreen.screens.max(by: {
            let a = $0.frame.intersection(anchor), b = $1.frame.intersection(anchor)
            return a.width * a.height < b.width * b.height
          }) else {
      if isVisible { orderOut(nil) }
      return
    }
    let safe = screen.visibleFrame.insetBy(dx: 10, dy: 10)
    let w = frame.width, h = frame.height
    let below = NSPoint(x: anchor.midX - w / 2, y: anchor.minY - h - 10)
    var point = below
    if below.y < safe.minY {
      // Prefer the side over covering the permission list on short displays.
      point.y = anchor.minY + 12
      if anchor.maxX + 10 + w <= safe.maxX { point.x = anchor.maxX + 10 }
      else if anchor.minX - 10 - w >= safe.minX { point.x = anchor.minX - 10 - w }
    }
    point.x = max(safe.minX, min(point.x, safe.maxX - w)).rounded()
    point.y = max(safe.minY, min(point.y, safe.maxY - h)).rounded()
    if frame.origin != point { setFrameOrigin(point) }
    if !isVisible { orderFrontRegardless() }
  }

  // Window bounds only. Accessibility is precisely what we cannot assume.
  private func settingsFrame(pid: pid_t) -> CGRect? {
    guard let top = NSScreen.screens.first?.frame.maxY,
          let windows = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements],
            kCGNullWindowID) as? [[String: Any]] else { return nil }
    return windows.compactMap { info -> CGRect? in
      guard info[kCGWindowOwnerPID as String] as? pid_t == pid,
            info[kCGWindowLayer as String] as? Int == 0,
            let bounds = info[kCGWindowBounds as String] as? NSDictionary,
            var rect = CGRect(dictionaryRepresentation: bounds),
            rect.width > 300, rect.height > 200 else { return nil }
      rect.origin.y = top - rect.maxY
      return rect
    }.max { $0.width * $0.height < $1.width * $1.height }
  }
}

private final class AppBadge: NSView, NSDraggingSource {
  private let hint = NSTextField(wrappingLabelWithString: "")
  private var start: NSPoint?
  private(set) var dragging = false

  init() {
    super.init(frame: NSRect(x: 8, y: 6, width: 327, height: 70))
    let icon = NSImageView(image: NSApp.applicationIconImage)
    icon.imageScaling = .scaleProportionallyUpOrDown
    icon.frame = NSRect(x: 6, y: 11, width: 48, height: 48)
    let name = NSTextField(labelWithString: "Liftgate Sidebar")
    name.font = .systemFont(ofSize: 14, weight: .semibold)
    name.frame = NSRect(x: 64, y: 40, width: 248, height: 20)
    hint.font = .systemFont(ofSize: 12)
    hint.textColor = .secondaryLabelColor
    hint.frame = NSRect(x: 64, y: 6, width: 260, height: 32)
    [icon, name, hint].forEach(addSubview)
    setAccessibilityElement(true)
    setAccessibilityRole(.image)
    setAccessibilityLabel(name.stringValue)
  }

  required init?(coder: NSCoder) { nil }

  func setInstructions(zh: Bool) {
    hint.stringValue = zh ? "把此卡片拖入权限列表，然后打开开关。" :
      "Drag this card into the permission list, then turn on the switch."
    setAccessibilityHelp(hint.stringValue)
  }

  override func hitTest(_ point: NSPoint) -> NSView? { super.hitTest(point) == nil ? nil : self }
  override func resetCursorRects() { addCursorRect(bounds, cursor: .openHand) }
  override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
  override func mouseDown(with event: NSEvent) { start = event.locationInWindow }
  override func mouseUp(with event: NSEvent) { start = nil }

  override func mouseDragged(with event: NSEvent) {
    guard let start, hypot(event.locationInWindow.x - start.x, event.locationInWindow.y - start.y) >= 4,
          let image = bitmapImageRepForCachingDisplay(in: bounds) else { return }
    self.start = nil
    let url = Bundle.main.bundleURL
    let item = NSPasteboardItem()
    item.setString("", forType: PermissionPanel.dragType)
    item.setString(url.absoluteString, forType: .fileURL)
    item.setPropertyList([url.path], forType: .init("NSFilenamesPboardType"))
    cacheDisplay(in: bounds, to: image)
    let preview = NSImage(size: bounds.size)
    preview.addRepresentation(image)
    let drag = NSDraggingItem(pasteboardWriter: item)
    drag.setDraggingFrame(bounds, contents: preview)
    dragging = true
    beginDraggingSession(with: [drag], event: event, source: self)
  }

  func draggingSession(_ session: NSDraggingSession,
                       sourceOperationMaskFor context: NSDraggingContext) -> NSDragOperation {
    // Never treat our own app as a file to be sent to a peer.
    context == .outsideApplication ? .copy : []
  }

  func draggingSession(_ session: NSDraggingSession, endedAt point: NSPoint, operation: NSDragOperation) {
    dragging = false
  }
}
