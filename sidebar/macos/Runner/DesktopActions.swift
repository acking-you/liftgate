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
  private lazy var permissions = PermissionPanel()
  private let channel: FlutterMethodChannel

  init(_ controller: FlutterViewController) {
    channel = FlutterMethodChannel(name: "liftgate/sidebar/actions",
                                   binaryMessenger: controller.engine.binaryMessenger)
    channel.setMethodCallHandler { [weak self] call, reply in
      guard let self else { reply(nil); return }
      switch call.method {
      case "selection":
        self.previous = nil
        guard let pid = call.arguments as? String else { reply(nil); return }
        let current: Selection
        switch self.capture(pid) {
        case .none: reply(nil); return
        case .permission: reply(["permission": true]); return
        case .copy: reply(["copy": true]); return
        case .text(let text): reply(["text": text]); return
        case .editable(let value): current = value
        }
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
          guard case let .editable(now) = self.capture(String(old.app.processIdentifier)),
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
      case "accessibility", "screenRecording":
        let kind: PermissionPanel.Permission = call.method == "accessibility" ? .accessibility : .screen
        reply(self.permissions.present(kind, zh: call.arguments as? Bool == true))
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

  private enum Reading {
    case none, permission, copy, text(String), editable(Selection)
  }

  private func capture(_ pid: String) -> Reading {
    guard !IsSecureEventInputEnabled(),
          let app = NSWorkspace.shared.frontmostApplication,
          String(app.processIdentifier) == pid, app.processIdentifier != getpid() else { return .none }
    guard AXIsProcessTrusted() else { return .permission }
    let process = AXUIElementCreateApplication(app.processIdentifier)
    AXUIElementSetMessagingTimeout(process, 0.35)
    guard let editor = element(process, kAXFocusedUIElementAttribute) else { return .none }
    AXUIElementSetMessagingTimeout(editor, 0.35)
    guard (read(editor, kAXSubroleAttribute) as? String) != kAXSecureTextFieldSubrole else { return .none }
    var range = CFRange()
    let raw = read(editor, kAXSelectedTextRangeAttribute)
    let hasRange = raw.map {
      CFGetTypeID($0) == AXValueGetTypeID() &&
        AXValueGetValue($0 as! AXValue, .cfRange, &range) && range.location >= 0
    } ?? false
    guard let text = read(editor, kAXSelectedTextAttribute) as? String, !text.isEmpty else {
      let role = read(editor, kAXRoleAttribute) as? String ?? ""
      if hasRange && range.length == 0 &&
          [kAXTextFieldRole, kAXTextAreaRole, kAXComboBoxRole].contains(role) { return .none }
      return IsSecureEventInputEnabled() ? .none : .copy
    }
    guard text.unicodeScalars.count <= 8000, !IsSecureEventInputEnabled() else { return .none }
    // Browsers often expose the selection without an editable AX range.
    // Its text is sufficient for translation, never for replacement.
    guard hasRange, range.length > 0, range.length <= 16000,
          let window = element(process, kAXFocusedWindowAttribute) else { return .text(text) }
    return .editable(Selection(app: app, window: window, editor: editor, range: range, text: text))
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
