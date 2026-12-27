import Cocoa
import FlutterMacOS
import ApplicationServices
import Carbon
import Vision

// Keep the original AX objects in this process. A text value alone cannot
// identify which window, editor or occurrence may be edited.
final class DesktopActions {
  private struct Selection {
    let app: NSRunningApplication
    let window: AXUIElement
    let editor: AXUIElement
    let range: CFRange
    let text: String
    let token = UUID().uuidString
    let time = ProcessInfo.processInfo.systemUptime
  }
  private var previous: Selection?
  private let channel: FlutterMethodChannel

  init(_ controller: FlutterViewController) {
    channel = FlutterMethodChannel(name: "liftgate/sidebar/actions",
                                   binaryMessenger: controller.engine.binaryMessenger)
    channel.setMethodCallHandler { [weak self] call, reply in
      guard let self else { reply(nil); return }
      switch call.method {
      case "selection":
        self.previous = nil
        guard let current = self.capture() else { reply(nil); return }
        var writable = DarwinBoolean(false)
        let canReplace = AXUIElementIsAttributeSettable(current.editor,
          kAXSelectedTextAttribute as CFString, &writable) == .success && writable.boolValue
        var result = ["text": current.text]
        if canReplace {
          self.previous = current
          result["token"] = current.token
          DispatchQueue.main.asyncAfter(deadline: .now() + 120) { [weak self, token = current.token] in
            if self?.previous?.token == token { self?.previous = nil }
          }
        }
        reply(result)
      case "replace":
        let args = call.arguments as? [String: String]
        let old = self.previous
        self.previous = nil
        guard let old, old.token == args?["token"], let text = args?["text"],
              ProcessInfo.processInfo.systemUptime - old.time < 120,
              !old.app.isTerminated, old.app.activate(options: []) else { reply(false); return }
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.18) {
          guard let now = self.capture(),
                old.app == now.app, CFEqual(old.window, now.window),
                CFEqual(old.editor, now.editor), old.text == now.text,
                old.range.location == now.range.location,
                old.range.length == now.range.length else { reply(false); return }
          reply(AXUIElementSetAttributeValue(now.editor, kAXSelectedTextAttribute as CFString,
                                             text as CFString) == .success)
        }
      case "discard":
        self.previous = nil
        reply(nil)
      case "ocr":
        self.recognize(reply)
      case "accessibility":
        NSWorkspace.shared.open(URL(string:
          "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")!)
        reply(nil)
      default: reply(FlutterMethodNotImplemented)
      }
    }
  }

  private func read(_ e: AXUIElement, _ key: String) -> CFTypeRef? {
    var value: CFTypeRef?
    guard AXUIElementCopyAttributeValue(e, key as CFString, &value) == .success else { return nil }
    return value
  }

  private func element(_ parent: AXUIElement, _ key: String) -> AXUIElement? {
    guard let value = read(parent, key), CFGetTypeID(value) == AXUIElementGetTypeID() else { return nil }
    return (value as! AXUIElement)
  }

  private func capture() -> Selection? {
    guard AXIsProcessTrusted(), !IsSecureEventInputEnabled(),
          let app = NSWorkspace.shared.frontmostApplication,
          app.processIdentifier != getpid() else { return nil }
    let process = AXUIElementCreateApplication(app.processIdentifier)
    AXUIElementSetMessagingTimeout(process, 0.35)
    guard let window = element(process, kAXFocusedWindowAttribute),
          let editor = element(process, kAXFocusedUIElementAttribute),
          (read(editor, kAXSubroleAttribute) as? String) != "AXSecureTextField",
          let raw = read(editor, kAXSelectedTextRangeAttribute),
          CFGetTypeID(raw) == AXValueGetTypeID() else { return nil }
    var range = CFRange()
    guard AXValueGetValue(raw as! AXValue, .cfRange, &range),
          range.location >= 0, range.length > 0, range.length <= 16000,
          let text = read(editor, kAXSelectedTextAttribute) as? String,
          !text.isEmpty, text.unicodeScalars.count <= 8000 else { return nil }
    return Selection(app: app, window: window, editor: editor, range: range, text: text)
  }

  // The system region picker is shown only on the explicit OCR command.
  // The image never enters Dart, a pasteboard or a model request.
  private func recognize(_ reply: @escaping FlutterResult) {
    DispatchQueue.global(qos: .userInitiated).async {
      let fm = FileManager.default
      let dir = fm.temporaryDirectory.appendingPathComponent(UUID().uuidString)
      let url = dir.appendingPathComponent("region.png")
      var text: String?
      defer {
        try? fm.removeItem(at: dir)
        let result = text
        DispatchQueue.main.async { reply(result) }
      }
      do {
        try fm.createDirectory(at: dir, withIntermediateDirectories: false,
                               attributes: [.posixPermissions: 0o700])
        let task = Process()
        task.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
        task.arguments = ["-i", "-x", "-s", url.path]
        task.standardOutput = FileHandle.nullDevice
        task.standardError = FileHandle.nullDevice
        try task.run()
        task.waitUntilExit()
        guard task.terminationStatus == 0, fm.fileExists(atPath: url.path) else { return }
        let request = VNRecognizeTextRequest()
        request.recognitionLevel = .accurate
        request.recognitionLanguages = ["zh-Hans", "en-US"]
        try VNImageRequestHandler(url: url).perform([request])
        text = request.results?.compactMap { $0.topCandidates(1).first?.string }.joined(separator: "\n")
      } catch { return }
    }
  }
}
