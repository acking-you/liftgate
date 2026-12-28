#include <flutter/dart_project.h>
#include <flutter/flutter_view_controller.h>
#include <flutter/method_channel.h>
#include <flutter/standard_method_codec.h>
#include <flutter_windows.h>
#include <windows.h>
#include <dwmapi.h>

#include <algorithm>
#include <cstdlib>
#include <memory>
#include <utility>

#include "flutter/generated_plugin_registrant.h"
#include "resource.h"
#include "utils.h"
#include "selection.h"
#include "sidebar_interaction.h"

namespace {

// Only the Flutter view and its hidden host exist before the first frame.
// Dart owns the dock position and works in logical pixels on every platform.
class SidebarWindow {
 public:
  int Run(HINSTANCE instance) {
    WNDCLASSW wc{};
    wc.lpfnWndProc = WndProc;
    wc.hInstance = instance;
    wc.hCursor = LoadCursor(nullptr, IDC_ARROW);
    wc.hIcon = LoadIcon(instance, MAKEINTRESOURCE(IDI_APP_ICON));
    wc.lpszClassName = L"LiftgateSidebarWindow";
    if (!RegisterClassW(&wc)) return EXIT_FAILURE;

    POINT pointer{};
    GetCursorPos(&pointer);
    HMONITOR monitor = MonitorFromPoint(pointer, MONITOR_DEFAULTTOPRIMARY);
    MONITORINFO screen{};
    screen.cbSize = sizeof(screen);
    if (!GetMonitorInfoW(monitor, &screen)) return EXIT_FAILURE;
    const int dpi = static_cast<int>(FlutterDesktopGetDpiForMonitor(monitor));
    const int width = MulDiv(222, dpi, 96);
    const int height = MulDiv(38, dpi, 96);
    const auto& work = screen.rcWork;
    HWND window = CreateWindowExW(
        WS_EX_TOPMOST, wc.lpszClassName, L"Liftgate Sidebar",
        WS_POPUP | WS_CLIPCHILDREN, work.right - width - MulDiv(16, dpi, 96),
        work.bottom - height - MulDiv(14, dpi, 96), width, height, nullptr,
        nullptr, instance, this);
    if (!window) return EXIT_FAILURE;

    // Ask Windows 11 to clip the borderless flyout. Older systems ignore it.
    const DWM_WINDOW_CORNER_PREFERENCE corners = DWMWCP_ROUND;
    DwmSetWindowAttribute(window, DWMWA_WINDOW_CORNER_PREFERENCE, &corners,
                          sizeof(corners));

    auto args = GetCommandLineArguments();
    const bool expand = std::find(args.begin(), args.end(), "--expanded") != args.end();
    flutter::DartProject project(L"data");
    project.set_dart_entrypoint_arguments(std::move(args));
    controller_ = std::make_unique<flutter::FlutterViewController>(width, height, project);
    if (!controller_->engine() || !controller_->view()) {
      DestroyWindow(window);
      return EXIT_FAILURE;
    }
    RegisterPlugins(controller_->engine());
    selection_ = std::make_unique<SelectionActions>(controller_->engine()->messenger());
    view_ = controller_->view()->GetNativeWindow();
    SetParent(view_, window);
    interaction_ = std::make_unique<SidebarInteraction>(
        controller_->engine()->messenger(), window, view_);
    Resize(window);
    controller_->engine()->SetNextFrameCallback([window, expand]() {
      // nativeapi skips tool windows when discovering a hidden Flutter host.
      // Set the flag after that lookup, but before the first ShowWindow.
      const auto style = GetWindowLongPtrW(window, GWL_EXSTYLE);
      SetWindowLongPtrW(window, GWL_EXSTYLE, style | WS_EX_TOOLWINDOW);
      ShowWindow(window, expand ? SW_SHOWNORMAL : SW_SHOWNOACTIVATE);
    });
    controller_->ForceRedraw();

    MSG msg{};
    int result;
    while ((result = GetMessageW(&msg, nullptr, 0, 0)) > 0) {
      TranslateMessage(&msg);
      DispatchMessageW(&msg);
    }
    return result == 0 ? EXIT_SUCCESS : EXIT_FAILURE;
  }

 private:
  static LRESULT CALLBACK WndProc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_NCCREATE) {
      auto params = reinterpret_cast<CREATESTRUCTW*>(lp);
      SetWindowLongPtrW(hwnd, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(params->lpCreateParams));
    }
    auto self = reinterpret_cast<SidebarWindow*>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
    return self ? self->Handle(hwnd, msg, wp, lp) : DefWindowProcW(hwnd, msg, wp, lp);
  }

  void Resize(HWND window) {
    RECT frame{};
    if (view_ && GetClientRect(window, &frame)) {
      MoveWindow(view_, 0, 0, frame.right, frame.bottom, TRUE);
    }
  }

  LRESULT Handle(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_TIMER && interaction_ && interaction_->OnTimer(wp)) return 0;
    if (controller_ && controller_->engine()) {
      if (msg == WM_DISPLAYCHANGE || msg == WM_DPICHANGED ||
          (msg == WM_SETTINGCHANGE && wp == SPI_SETWORKAREA)) {
        flutter::MethodChannel<> channel(controller_->engine()->messenger(),
            "liftgate/sidebar/display", &flutter::StandardMethodCodec::GetInstance());
        channel.InvokeMethod("changed", nullptr);
      }
      if (msg == WM_FONTCHANGE) controller_->engine()->ReloadSystemFonts();
      auto handled = controller_->HandleTopLevelWindowProc(hwnd, msg, wp, lp);
      if (handled) return *handled;
    }
    switch (msg) {
      case WM_DPICHANGED: {
        const auto& r = *reinterpret_cast<const RECT*>(lp);
        SetWindowPos(hwnd, nullptr, r.left, r.top, r.right - r.left, r.bottom - r.top,
                     SWP_NOZORDER | SWP_NOACTIVATE);
        return 0;
      }
      case WM_SIZE:
        Resize(hwnd);
        return 0;
      case WM_SETFOCUS:
        if (view_) SetFocus(view_);
        return 0;
      case WM_ACTIVATE:
        if (view_ && LOWORD(wp) != WA_INACTIVE) SetFocus(view_);
        return 0;
      case WM_DESTROY:
        interaction_.reset();
        view_ = nullptr;
        PostQuitMessage(0);
        return 0;
    }
    return DefWindowProcW(hwnd, msg, wp, lp);
  }

  std::unique_ptr<flutter::FlutterViewController> controller_;
  std::unique_ptr<SelectionActions> selection_;
  std::unique_ptr<SidebarInteraction> interaction_;
  HWND view_ = nullptr;
};

}  // namespace

int APIENTRY wWinMain(HINSTANCE instance, HINSTANCE, wchar_t*, int) {
  if (!AttachConsole(ATTACH_PARENT_PROCESS) && IsDebuggerPresent()) {
    CreateAndAttachConsole();
  }
  if (FAILED(CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED))) return EXIT_FAILURE;
  const int result = SidebarWindow().Run(instance);
  CoUninitialize();
  return result;
}
