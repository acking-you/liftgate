#pragma once

#include <flutter/method_channel.h>
#include <flutter/standard_method_codec.h>
#include <windows.h>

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
      if (call.method_name() == "focus") {
        SetForegroundWindow(window_);
        if (GetForegroundWindow() == window_) SetFocus(view);
      } else if (call.method_name() == "watch") {
        const auto enabled = std::get_if<bool>(call.arguments());
        Watch(enabled && *enabled);
      } else {
        reply->NotImplemented();
        return;
      }
      reply->Success();
    });
  }

  ~SidebarInteraction() {
    Watch(false);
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

  void Watch(bool enabled) {
    if (drag_hook_) UnhookWinEvent(drag_hook_);
    if (capture_hook_) UnhookWinEvent(capture_hook_);
    drag_hook_ = capture_hook_ = nullptr;
    current_ = nullptr;
    KillTimer(window_, kTimer);
    visible_ = false;
    source_ = nullptr;
    if (!enabled) return;
    current_ = this;
    constexpr DWORD flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
    drag_hook_ = SetWinEventHook(EVENT_SYSTEM_DRAGDROPSTART, EVENT_SYSTEM_DRAGDROPEND,
                                 nullptr, OnDrag, 0, 0, flags);
    capture_hook_ = SetWinEventHook(EVENT_SYSTEM_CAPTURESTART, EVENT_SYSTEM_CAPTUREEND,
                                    nullptr, OnDrag, 0, 0, flags);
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
