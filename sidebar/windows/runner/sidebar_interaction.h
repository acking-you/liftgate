#pragma once

#include <flutter/method_channel.h>
#include <flutter/standard_method_codec.h>
#include <windows.h>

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
    const int button = GetSystemMetrics(SM_SWAPBUTTON) ? VK_RBUTTON : VK_LBUTTON;
    if ((GetAsyncKeyState(button) & 0x8000) == 0) {
      Show(false);
      return true;
    }
    // Explorer and other OLE sources commonly show the system drag image
    // without sending the accessibility drag-start event.
    if (!visible_ && IsWindowVisible(FindWindowW(L"SysDragImage", nullptr))) {
      Show(true);
    }
    return true;
  }

 private:
  static constexpr UINT_PTR kTimer = 0x4c47;
  static inline SidebarInteraction* current_ = nullptr;

  static void CALLBACK OnDrag(HWINEVENTHOOK hook, DWORD event, HWND, LONG,
                              LONG, DWORD, DWORD) {
    if (current_ && current_->hook_ == hook) {
      current_->Show(event == EVENT_SYSTEM_DRAGDROPSTART);
    }
  }

  void Watch(bool enabled) {
    if (hook_) UnhookWinEvent(hook_);
    hook_ = nullptr;
    current_ = nullptr;
    KillTimer(window_, kTimer);
    if (!enabled) {
      visible_ = false;
      return;
    }
    current_ = this;
    hook_ = SetWinEventHook(EVENT_SYSTEM_DRAGDROPSTART, EVENT_SYSTEM_DRAGDROPEND,
                            nullptr, OnDrag, 0, 0,
                            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS);
    SetTimer(window_, kTimer, 80, nullptr);
  }

  void Show(bool active) {
    if (active == visible_) return;
    visible_ = active;
    channel_.InvokeMethod("drag", std::make_unique<flutter::EncodableValue>(active));
  }

  flutter::MethodChannel<> channel_;
  HWND window_;
  HWINEVENTHOOK hook_ = nullptr;
  bool visible_ = false;
};
