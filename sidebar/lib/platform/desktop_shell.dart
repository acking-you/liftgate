import 'dart:async';
import 'dart:io';

import 'package:material_ui/material_ui.dart';
import 'package:nativeapi/nativeapi.dart' as na;
import 'package:nativeapi_flutter/nativeapi_flutter.dart'
    show ColorToNative, ImageAsset, RectToNative;

import '../models/sidebar_models.dart';

/// Abstracts native window geometry, tray icon, and global shortcut management so widget tests
/// can run headlessly without touching platform handles.
abstract interface class DesktopShell {
  Future<void> initialize({
    required DockPlacement placement,
    required bool expanded,
    required bool zh,
    required VoidCallback onToggle,
    required VoidCallback onBlur,
    required VoidCallback onRefreshQuota,
    required void Function(String? route) onOpenWeb,
    required VoidCallback onQuit,
  });

  Future<void> applyLayout({
    required DockPlacement placement,
    required bool expanded,
    bool animate = true,
    bool focusOnExpand = true,
  });

  Future<void> updateTraySummary(String? summaryText, {required bool zh});

  Future<void> quit();

  void dispose();
}

class NoopDesktopShell implements DesktopShell {
  @override
  Future<void> initialize({
    required DockPlacement placement,
    required bool expanded,
    required bool zh,
    required VoidCallback onToggle,
    required VoidCallback onBlur,
    required VoidCallback onRefreshQuota,
    required void Function(String? route) onOpenWeb,
    required VoidCallback onQuit,
  }) async {}

  @override
  Future<void> applyLayout({
    required DockPlacement placement,
    required bool expanded,
    bool animate = true,
    bool focusOnExpand = true,
  }) async {}

  @override
  Future<void> updateTraySummary(String? summaryText, {required bool zh}) async {}

  @override
  Future<void> quit() async {}

  @override
  void dispose() {}
}

class NativeDesktopShell implements DesktopShell {
  static const Size collapsedSizeMac = Size(292, 46);
  static const Size collapsedSizeCorner = Size(298, 48);
  static const Size expandedSizeMac = Size(534, 658);
  static const Size expandedSizeCorner = Size(534, 616);

  na.Window? _window;
  na.ListenerId? _windowListenerId;
  na.TrayIcon? _trayIcon;
  na.ListenerId? _trayListenerId;
  final List<na.MenuItem> _menuItems = <na.MenuItem>[];
  na.Shortcut? _globalShortcut;
  bool _suppressBlurUntilSettled = false;
  Timer? _blurGuardTimer;
  VoidCallback? _onToggle;
  VoidCallback? _onRefreshQuota;
  void Function(String? route)? _onOpenWeb;
  VoidCallback? _onQuit;
  bool? _trayMenuZh;

  @override
  Future<void> initialize({
    required DockPlacement placement,
    required bool expanded,
    required bool zh,
    required VoidCallback onToggle,
    required VoidCallback onBlur,
    required VoidCallback onRefreshQuota,
    required void Function(String? route) onOpenWeb,
    required VoidCallback onQuit,
  }) async {
    try {
      final win = na.WindowManager.instance.getCurrent();
      _window = win;
      if (win != null) {
        win.title = 'Liftgate Sidebar';
        win.titleBarStyle = na.TitleBarStyle.hidden;
        win.isWindowControlButtonsVisible = false;
        win.isResizable = false;
        win.isMovable = false;
        win.isMinimizable = false;
        win.isMaximizable = false;
        win.isFullScreenable = false;
        win.hasShadow = false;
        win.isAlwaysOnTop = true;
        win.isVisibleOnAllWorkspaces = true;
        win.isVisibleInTaskbar = false;
        win.backgroundColor = Colors.transparent.toNative();

        _windowListenerId = win.addListener((na.WindowEvent event) {
          if (event is na.WindowBlurredEvent && !_suppressBlurUntilSettled) {
            onBlur();
          }
        });
      }
    } catch (_) {
      // Keep running even if a compositor restricts specific window hints.
    }

    await applyLayout(
      placement: placement,
      expanded: expanded,
      animate: false,
      focusOnExpand: expanded,
    );

    await _setupTray(
      zh: zh,
      onToggle: onToggle,
      onRefreshQuota: onRefreshQuota,
      onOpenWeb: onOpenWeb,
      onQuit: onQuit,
    );
    _registerShortcut(onToggle);
  }

  Future<void> _setupTray({
    required bool zh,
    required VoidCallback onToggle,
    required VoidCallback onRefreshQuota,
    required void Function(String? route) onOpenWeb,
    required VoidCallback onQuit,
  }) async {
    _onToggle = onToggle;
    _onRefreshQuota = onRefreshQuota;
    _onOpenWeb = onOpenWeb;
    _onQuit = onQuit;
    try {
      final tray = na.TrayIcon.create();
      if (tray == null) return;
      _trayIcon = tray;

      final image = ImageAsset.fromAsset('assets/icons/liftgate.png');
      tray.icon = image;
      tray.iconSize = const na.Size(width: 18, height: 18);
      tray.setTooltip(zh ? 'Liftgate 侧边栏' : 'Liftgate Sidebar');
      _rebuildTrayMenu(zh: zh);

      _trayListenerId = tray.addListener((na.TrayIconEvent event) {
        if (event is na.TrayIconClickedEvent) {
          onToggle();
        }
      });
      tray.setVisible(true);
    } catch (_) {
      // Tray integration is optional (e.g., minimal Linux window managers).
    }
  }

  void _rebuildTrayMenu({required bool zh}) {
    final tray = _trayIcon;
    final onToggle = _onToggle;
    final onRefreshQuota = _onRefreshQuota;
    final onOpenWeb = _onOpenWeb;
    final onQuit = _onQuit;
    if (tray == null ||
        onToggle == null ||
        onRefreshQuota == null ||
        onOpenWeb == null ||
        onQuit == null) {
      return;
    }
    _trayMenuZh = zh;
    _menuItems.clear();
    final shortcut = Platform.isMacOS ? '⇧⌘L' : 'Ctrl+Shift+L';
    final menu = na.Menu.create();
    if (menu == null) return;

    void addAction(String label, VoidCallback handler) {
      final item = na.MenuItem.createWithLabelAndType(
        label,
        na.MenuItemType.normal,
      );
      if (item == null) return;
      item.addListener((na.MenuEvent event) {
        if (event is na.MenuItemClickedEvent) handler();
      });
      menu.addItem(item);
      _menuItems.add(item);
    }

    void addSeparator() {
      final sep = na.MenuItem.createWithLabelAndType(
        '',
        na.MenuItemType.separator,
      );
      if (sep != null) {
        menu.addItem(sep);
        _menuItems.add(sep);
      }
    }

    addAction(
      zh ? '显示 / 收起侧边栏 ($shortcut)' : 'Toggle Sidebar ($shortcut)',
      onToggle,
    );
    addSeparator();
    addAction(zh ? '打开 Web 控制台' : 'Open Web Dashboard', () => onOpenWeb('/overview'));
    addAction(zh ? '用量与配额 (Web)' : 'Usage & Quota (Web)', () => onOpenWeb('/usage'));
    addAction(zh ? '账号与实例 (Web)' : 'Providers & Accounts (Web)', () => onOpenWeb('/providers'));
    addSeparator();
    addAction(zh ? '立即刷新配额' : 'Refresh Plan Quota Now', onRefreshQuota);
    addAction(zh ? '退出 Liftgate 侧边栏' : 'Quit Liftgate Sidebar', onQuit);
    tray.setContextMenu(menu);
  }

  void _registerShortcut(VoidCallback onToggle) {
    try {
      if (!na.ShortcutManager.instance.isSupported()) return;
      final accelerator = Platform.isMacOS ? 'Cmd+Shift+L' : 'Ctrl+Shift+L';
      _globalShortcut = na.ShortcutManager.instance.registerWithOptions(
        na.ShortcutOptions(
          accelerator: accelerator,
          callback: onToggle,
          description: 'Toggle Liftgate Sidebar HUD',
          scope: na.ShortcutScope.global,
          enabled: true,
        ),
      );
    } catch (_) {
      // Ignore if shortcut is already taken or unavailable on Wayland without portal.
    }
  }

  @override
  Future<void> applyLayout({
    required DockPlacement placement,
    required bool expanded,
    bool animate = true,
    bool focusOnExpand = true,
  }) async {
    final win = _window;
    if (win == null) return;
    final resolved = placement.resolvedForHost();

    _suppressBlurUntilSettled = true;
    _blurGuardTimer?.cancel();
    _blurGuardTimer = Timer(const Duration(milliseconds: 360), () {
      _suppressBlurUntilSettled = false;
    });

    try {
      final rect = computeWindowRect(
        placement: resolved,
        expanded: expanded,
        workArea: _readPrimaryWorkArea(),
      );
      final nativeRect = rect.toNative();
      if (animate && na.Window.isBoundsAnimationSupported()) {
        win.animateBounds(nativeRect);
      } else {
        win.bounds = nativeRect;
      }

      if (expanded) {
        if (focusOnExpand) {
          win.show();
          win.focus();
        } else {
          win.showInactive();
        }
      } else {
        win.showInactive();
      }
    } catch (_) {
      // Best-effort positioning on restrictive compositors.
    }
  }

  /// Pure geometry helper computing the target logical window bounds for either macOS Top-Center
  /// Bar or Windows/Linux Bottom-Right Collapsible Bar.
  static Rect computeWindowRect({
    required DockPlacement placement,
    required bool expanded,
    required Rect workArea,
  }) {
    final isTop = placement == DockPlacement.top;
    final baseSize = isTop
        ? (expanded ? expandedSizeMac : collapsedSizeMac)
        : (expanded ? expandedSizeCorner : collapsedSizeCorner);

    final width = baseSize.width.clamp(220.0, (workArea.width - 24).clamp(220.0, 900.0));
    final height = baseSize.height.clamp(40.0, (workArea.height - 24).clamp(40.0, 820.0));

    if (isTop) {
      final left = workArea.left + (workArea.width - width) / 2;
      final top = workArea.top + (expanded ? 8.0 : 6.0);
      return Rect.fromLTWH(left, top, width, height);
    }

    // Windows & Linux: bottom-right collapsible bar expanding upward from the exact same corner.
    const marginRight = 16.0;
    const marginBottom = 14.0;
    final left = workArea.right - width - marginRight;
    final top = workArea.bottom - height - marginBottom;
    return Rect.fromLTWH(
      left.clamp(workArea.left + 8, workArea.right - width),
      top.clamp(workArea.top + 8, workArea.bottom - height),
      width,
      height,
    );
  }

  Rect _readPrimaryWorkArea() {
    try {
      final display = na.DisplayManager.instance.getPrimary();
      if (display != null) {
        final wa = display.workArea;
        if (wa.width > 200 && wa.height > 200) {
          return Rect.fromLTWH(wa.x, wa.y, wa.width, wa.height);
        }
        final sz = display.size;
        if (sz.width > 200 && sz.height > 200) {
          return Rect.fromLTWH(0, 0, sz.width, sz.height);
        }
      }
    } catch (_) {}
    return const Rect.fromLTWH(0, 28, 1440, 872);
  }

  @override
  Future<void> updateTraySummary(String? summaryText, {required bool zh}) async {
    final tray = _trayIcon;
    if (tray == null) return;
    try {
      if (_trayMenuZh != zh) {
        _rebuildTrayMenu(zh: zh);
      }
      tray.setTooltip(
        summaryText == null || summaryText.isEmpty
            ? (zh ? 'Liftgate 侧边栏' : 'Liftgate Sidebar')
            : 'Liftgate · $summaryText',
      );
      if (Platform.isMacOS) {
        tray.setTitle(summaryText ?? '');
      }
    } catch (_) {}
  }

  @override
  Future<void> quit() async {
    dispose();
    exit(0);
  }

  @override
  void dispose() {
    _blurGuardTimer?.cancel();
    if (_window != null && _windowListenerId != null) {
      try {
        _window!.removeListener(_windowListenerId!);
      } catch (_) {}
    }
    if (_trayIcon != null && _trayListenerId != null) {
      try {
        _trayIcon!.removeListener(_trayListenerId!);
      } catch (_) {}
    }
    if (_globalShortcut != null) {
      try {
        na.ShortcutManager.instance.unregisterWithId(_globalShortcut!.id);
      } catch (_) {}
      _globalShortcut = null;
    }
    _menuItems.clear();
    _trayIcon = null;
  }
}
