import Cocoa
import FlutterMacOS

class MainFlutterWindow: NSWindow {
  override func awakeFromNib() {
    let flutterViewController = FlutterViewController()
    flutterViewController.backgroundColor = .clear
    self.contentViewController = flutterViewController

    self.isOpaque = false
    self.backgroundColor = .clear
    self.hasShadow = false
    self.titleVisibility = .hidden
    self.titlebarAppearsTransparent = true
    self.styleMask.insert(.fullSizeContentView)
    self.styleMask.remove(.titled)
    self.styleMask.remove(.resizable)
    self.level = .floating
    self.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .stationary]

    if let screen = NSScreen.main {
      let visible = screen.visibleFrame
      let pillWidth: CGFloat = 280
      let pillHeight: CGFloat = 46
      let originX = visible.midX - pillWidth / 2
      let originY = visible.maxY - pillHeight - 8
      self.setFrame(NSRect(x: originX, y: originY, width: pillWidth, height: pillHeight), display: true)
    }

    RegisterGeneratedPlugins(registry: flutterViewController)

    super.awakeFromNib()
  }
}
