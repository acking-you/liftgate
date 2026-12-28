#pragma once

#include <flutter/method_channel.h>
#include <flutter/standard_method_codec.h>
#include <windows.h>
#include <wtsapi32.h>

#include <cwchar>
#include <memory>

// OLE exposes the formats only to the actual drop target. The preview needs
// no IDataObject, file paths or clipboard access. desktop_drop handles Drop.
class SidebarInteraction {
 public:
  SidebarInteraction(flutter::BinaryMessenger* messenger, HWND window, HWND view)
      : channel_(messenger, "liftgate/sidebar/interaction",
                 &flutter::StandardMethodCodec::GetInstance()),
        window_(window) {
    channel_.SetMethodCallHandler([this, view](const auto& call, auto reply) {
      if (call.method_name() == "sessionActive") {
        reply->Success(flutter::EncodableValue(SessionActive()));
        return;
      }
      if (call.method_name() == "focus") {
        SetForegroundWindow(window_);
        if (GetForegroundWindow() == window_) SetFocus(view);
      } else if (call.method_name() == "watch") {
        const auto enabled = std::get_if<bool>(call.arguments());
        if (!Watch(enabled && *enabled)) {
          reply->Error("drag_unavailable", "Windows could not monitor all drag sources.");
          return;
        }
      } else {
        reply->NotImplemented();
        return;
      }
      reply->Success();
    });
  }

  ~SidebarInteraction() {
    StopWatching();
    channel_.SetMethodCallHandler(nullptr);
  }

  bool OnTimer(WPARAM id) {
    if (id != kTimer) return false;
    // A source that exits without releasing the drag must not strand the
    // temporary target. There is no polling while the desktop is idle.
    if (source_) {
      GUITHREADINFO gui{};
      gui.cbSize = sizeof(gui);
      if (!GetGUIThreadInfo(thread_, &gui) || gui.hwndCapture != source_) {
        Show(false);
      }
    } else {
      const int button = GetSystemMetrics(SM_SWAPBUTTON) ? VK_RBUTTON : VK_LBUTTON;
      if ((GetAsyncKeyState(button) & 0x8000) == 0) Show(false);
    }
    return true;
  }

 private:
  static bool SessionActive() {
    LPWSTR buffer = nullptr;
    DWORD bytes = 0;
    if (!WTSQuerySessionInformationW(WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION,
                                     WTSSessionInfoEx, &buffer, &bytes)) {
      return false;
    }
    const auto* info = reinterpret_cast<const WTSINFOEXW*>(buffer);
    const bool active = bytes >= sizeof(WTSINFOEXW) && info->Level == 1 &&
        info->Data.WTSInfoExLevel1.SessionState == WTSActive &&
        info->Data.WTSInfoExLevel1.SessionFlags == WTS_SESSIONSTATE_UNLOCK;
    WTSFreeMemory(buffer);
    return active;
  }

  static constexpr UINT_PTR kTimer = 0x4c47;
  static inline SidebarInteraction* current_ = nullptr;

  // WinEvents are delivered on the registering UI thread. DoDragDrop can
  // capture the mouse without raising EVENT_SYSTEM_DRAGDROPSTART. Only
  // accept OLE's hidden drag window, never ordinary mouse capture (such
  // as selecting text or resizing a window).
  static void CALLBACK OnDrag(HWINEVENTHOOK hook, DWORD event, HWND hwnd, LONG,
                              LONG, DWORD thread, DWORD) {
    auto* self = current_;
    if (!self) return;
    if (hook == self->capture_hook_) {
      if (event == EVENT_SYSTEM_CAPTUREEND) {
        if (self->source_ == hwnd && self->thread_ == thread) self->Show(false);
        return;
      }
      wchar_t name[64]{};
      if (!hwnd || !GetClassNameW(hwnd, name, 64) ||
          std::wcscmp(name, L"CLIPBRDWNDCLASS") != 0) return;
      self->source_ = hwnd;
      self->thread_ = thread;
      self->Show(true);
    } else if (hook == self->drag_hook_ && !self->source_) {
      self->Show(event == EVENT_SYSTEM_DRAGDROPSTART);
    }
  }

  void StopWatching() {
    if (drag_hook_) UnhookWinEvent(drag_hook_);
    if (capture_hook_) UnhookWinEvent(capture_hook_);
    drag_hook_ = capture_hook_ = nullptr;
    current_ = nullptr;
    KillTimer(window_, kTimer);
    visible_ = false;
    source_ = nullptr;
  }

  bool Watch(bool enabled) {
    if (!enabled) {
      StopWatching();
      return true;
    }
    if (drag_hook_ && capture_hook_) return true;
    constexpr DWORD flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
    drag_hook_ = SetWinEventHook(EVENT_SYSTEM_DRAGDROPSTART, EVENT_SYSTEM_DRAGDROPEND,
                                 nullptr, OnDrag, 0, 0, flags);
    capture_hook_ = SetWinEventHook(EVENT_SYSTEM_CAPTURESTART, EVENT_SYSTEM_CAPTUREEND,
                                    nullptr, OnDrag, 0, 0, flags);
    // The two sources cover different applications. Do not report an
    // enabled switch when only one of them could be registered.
    if (!drag_hook_ || !capture_hook_) {
      StopWatching();
      return false;
    }
    current_ = this;
    return true;
  }

  void Show(bool active) {
    if (!active) source_ = nullptr;
    if (active == visible_) return;
    visible_ = active;
    if (active) {
      SetTimer(window_, kTimer, 180, nullptr);
    } else {
      KillTimer(window_, kTimer);
    }
    channel_.InvokeMethod("drag", std::make_unique<flutter::EncodableValue>(active));
  }

  flutter::MethodChannel<> channel_;
  HWND window_;
  HWINEVENTHOOK drag_hook_ = nullptr;
  HWINEVENTHOOK capture_hook_ = nullptr;
  HWND source_ = nullptr;
  DWORD thread_ = 0;
  bool visible_ = false;
};
