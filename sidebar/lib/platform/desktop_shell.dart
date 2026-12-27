import 'dart:async';
import 'dart:io';
import 'dart:math' as math;

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';
import 'package:nativeapi/nativeapi.dart' as na;
import 'package:nativeapi_flutter/nativeapi_flutter.dart'
    show ColorToNative, ImageAsset, RectToNative;

import '../models/sidebar_models.dart';

/// Abstracts native window geometry, tray icon, and global shortcut management so widget tests
/// can run headlessly without touching platform handles.
abstract interface class DesktopShell {
  String? get shortcutHint;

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
    bool updateFocus = true,
  });

  Future<void> updateTraySummary(String? summaryText, {required bool zh});

  void hide();

  Future<void> quit();

  void dispose();
}

class NativeDesktopShell implements DesktopShell {
  static const _display = MethodChannel('liftgate/sidebar/display');
  static const _app = na.Application.instance;
  static const _screens = na.DisplayManager.instance;

  na.Window? _window;
  na.TrayIcon? _tray;
  na.Shortcut? _shortcut;

  @override
  String? get shortcutHint => _shortcut?.isEnabled == true
      ? (Platform.isMacOS ? '⇧⌘L' : 'Ctrl+Shift+L')
      : null;

  na.ListenerId? _appListener, _windowListener, _displayListener, _trayListener;
  final _actions =
      <({na.MenuItem item, na.ListenerId listener, String zh, String en})>[];
  bool? _menuZh;
  String? _summary;
  na.DisplayId? _displayId;
  Timer? _layoutTimer;
  Timer? _blurTimer;
  bool _settingBounds = false;
  bool _layoutPending = false;
  bool _focusPending = false;
  bool _expanded = false;
  bool _hidden = false;
  double _height = 400;
  DockPlacement _placement = DockPlacement.auto;

  /// A later launch may reveal the same window. Never forward credentials,
  /// paths, gateway choices or actions to another process.
  bool claim(
    SidebarLaunchConfig config,
    void Function(SidebarLaunchConfig) reopen,
  ) {
    final dir = config.sidebarDirectory.absolute;
    final path = dir.existsSync() ? dir.resolveSymbolicLinksSync() : dir.path;
    final key = Platform.isWindows ? path.toLowerCase() : path;
    final id =
        'dev.liftgate.sidebar|$key|${config.listen ?? ''}|${config.remote ?? ''}';
    final options = [
      if (config.initialEdge case final edge?) '--edge=${edge.toWire()}',
      if (config.initialLocale case final lang?) '--lang=${lang.toWire()}',
    ];
    if (!_app.requestSingleInstanceLock(id, options)) return false;
    _appListener = _app.addListener((event) {
      if (event is na.ApplicationSecondInstanceEvent) {
        reopen(SidebarLaunchConfig.fromArgs(event.arguments));
      } else if (event is na.ApplicationReopenedEvent) {
        reopen(const SidebarLaunchConfig());
      }
    });
    return true;
  }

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
    final win = _window = na.WindowManager.instance.getCurrent();
    if (win != null) {
      win.title = 'Liftgate Sidebar';
      // The Windows and macOS hosts start borderless, before Flutter paints.
      if (Platform.isLinux) {
        win.titleBarStyle = na.TitleBarStyle.hidden;
        win.isResizable = false;
        win.isMovable = false;
      }
      win.hasShadow = Platform.isMacOS;
      win.isVisibleInTaskbar = false;
      win.isAlwaysOnTop = true;
      win.isVisibleOnAllWorkspaces = true;
      win.backgroundColor = Colors.transparent.toNative();
      _windowListener = win.addListener((event) {
        if (event is na.WindowBlurredEvent && _expanded && !win.isFocused) {
          // Clicking the tray can blur the window before its click is
          // delivered. Let the explicit toggle consume the same gesture.
          _blurTimer?.cancel();
          _blurTimer = Timer(const Duration(milliseconds: 180), () {
            if (_expanded && !win.isFocused) onBlur();
          });
        } else if (event is na.WindowScaleFactorChangedEvent) {
          _scheduleLayout();
        }
      });
      _displayListener = _screens.addListener((_) => _scheduleLayout());
      if (Platform.isWindows) {
        _display.setMethodCallHandler((_) async => _scheduleLayout());
      }
      await applyLayout(
        placement: placement,
        expanded: expanded,
        updateFocus: false,
      );
      // The Windows runner reveals the tool window after its first frame.
      if (!Platform.isWindows) {
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (_window == null) return;
          if (_expanded) {
            win.show();
          } else {
            win.showInactive();
          }
        });
      }
    }

    void toggle() {
      _blurTimer?.cancel();
      if (!_expanded) _displayId = null;
      onToggle();
    }

    final accelerator = Platform.isMacOS ? 'Cmd+Shift+L' : 'Ctrl+Shift+L';
    try {
      final shortcuts = na.ShortcutManager.instance;
      if (shortcuts.isSupported()) {
        _shortcut = shortcuts.registerWithOptions(
          na.ShortcutOptions(
            accelerator: accelerator,
            callback: toggle,
            description: 'Toggle Liftgate Sidebar',
            scope: na.ShortcutScope.global,
            enabled: true,
          ),
        );
      }
    } on Exception {
      // Another application can own the accelerator.
    }
    final tray = _tray = na.TrayIcon.create();
    if (tray == null) return;
    tray.icon = ImageAsset.fromAsset('assets/icons/liftgate.png');
    tray.iconSize = const na.Size(width: 18, height: 18);
    _trayListener = tray.addListener((event) {
      if (event is na.TrayIconClickedEvent) toggle();
    });
    final menu = na.Menu.create();
    if (menu != null) {
      void action(String zh, String en, VoidCallback callback) {
        final item = na.MenuItem.createWithLabelAndType(
          en,
          na.MenuItemType.normal,
        );
        if (item == null) return;
        final listener = item.addListener((event) {
          if (event is na.MenuItemClickedEvent) callback();
        });
        _actions.add((item: item, listener: listener, zh: zh, en: en));
        menu.addItem(item);
      }

      final keys = shortcutHint;
      final suffix = keys == null ? '' : ' ($keys)';
      action('显示 / 收起侧边栏$suffix', 'Toggle Sidebar$suffix', toggle);
      action('打开 Web 控制台', 'Open Web Dashboard', () => onOpenWeb('/overview'));
      action('用量与配额', 'Usage & Quota', () => onOpenWeb('/usage'));
      action('账号与实例', 'Providers & Accounts', () => onOpenWeb('/providers'));
      action('立即刷新配额', 'Refresh Quota', onRefreshQuota);
      action('退出 Liftgate 侧边栏', 'Quit Liftgate Sidebar', onQuit);
      tray.setContextMenu(menu);
      tray.setContextMenuTrigger(na.ContextMenuTrigger.rightClicked);
    }
    await updateTraySummary(null, zh: zh);
    tray.setVisible(true);
  }

  void _scheduleLayout([Duration delay = const Duration(milliseconds: 100)]) {
    if (_hidden) return;
    _layoutTimer?.cancel();
    _layoutTimer = Timer(delay, () {
      unawaited(
        applyLayout(
          placement: _placement,
          expanded: _expanded,
          updateFocus: false,
        ),
      );
    });
  }

  @override
  void hide() {
    _blurTimer?.cancel();
    _layoutTimer?.cancel();
    _expanded = false;
    _hidden = true;
    _window?.hide();
  }

  // Keep the docked edge fixed. Long lists scroll instead of growing off-screen.
  void fitHeight(double height) {
    final next = height.ceilToDouble().clamp(248.0, 520.0);
    if (!_expanded || _height == next) return;
    _height = next;
    // Leave Flutter's post-frame callback before asking AppKit to redraw.
    _scheduleLayout(Duration.zero);
  }

  @override
  Future<void> applyLayout({
    required DockPlacement placement,
    required bool expanded,
    bool updateFocus = true,
  }) async {
    if (updateFocus || !expanded) _blurTimer?.cancel();
    if (_hidden && !expanded) return;
    _hidden = false;
    _placement = placement;
    _expanded = expanded;
    final win = _window;
    if (win == null) return;
    // AppKit pumps Flutter messages while waiting for a matching frame.
    // A nested resize would replace that frame and stall the outer resize.
    _layoutPending = true;
    _focusPending |= updateFocus;
    if (_settingBounds) return;
    _settingBounds = true;
    try {
      while (_layoutPending) {
        _layoutPending = false;
        final area = _workArea();
        if (area == null) break;
        win.bounds = computeWindowRect(
          placement: _placement.resolvedForHost(),
          expanded: _expanded,
          workArea: area,
          expandedHeight: _height,
        ).toNative();
      }
    } finally {
      _settingBounds = false;
    }
    if (!_focusPending) return;
    _focusPending = false;
    if (_expanded) {
      win.show();
      win.focus();
    } else if (win.isFocused) {
      win.blur();
    }
  }

  Rect? _workArea() {
    final displays = _screens.getAll();
    if (displays.isEmpty) return null;
    final cursor = _screens.getCursorPosition();
    bool underCursor(na.Display display) {
      final origin = display.position;
      final size = display.size;
      return Rect.fromLTWH(
        origin.x,
        origin.y,
        size.width,
        size.height,
      ).contains(Offset(cursor.x, cursor.y));
    }

    final display =
        displays.where((d) => d.id == _displayId).firstOrNull ??
        displays.where(underCursor).firstOrNull ??
        _screens.getPrimary() ??
        displays.first;
    _displayId = display.id;
    final area = display.workArea;
    if (area.width > 0 && area.height > 0) {
      return Rect.fromLTWH(area.x, area.y, area.width, area.height);
    }
    final origin = display.position;
    final size = display.size;
    return Rect.fromLTWH(origin.x, origin.y, size.width, size.height);
  }

  // nativeapi uses logical pixels on every host, including mixed-DPI displays.
  static Rect computeWindowRect({
    required DockPlacement placement,
    required bool expanded,
    required Rect workArea,
    double expandedHeight = 400,
  }) {
    final top = placement == DockPlacement.top;
    final size = expanded
        ? Size(412, expandedHeight)
        : Size(top ? 208 : 222, top ? 34 : 38);
    final width = math.min(size.width, math.max(1.0, workArea.width - 24));
    final height = math.min(size.height, math.max(1.0, workArea.height - 24));
    final x = top
        ? workArea.center.dx - width / 2
        : workArea.right - width - 16;
    final y = top ? workArea.top + 6 : workArea.bottom - height - 14;
    return Rect.fromLTWH(
      math.max(x, workArea.left),
      math.max(y, workArea.top),
      width,
      height,
    );
  }

  @override
  Future<void> updateTraySummary(
    String? summaryText, {
    required bool zh,
  }) async {
    final tray = _tray;
    if (tray == null || (_menuZh == zh && _summary == summaryText)) return;
    if (_menuZh != zh) {
      for (final item in _actions) {
        item.item.label = zh ? item.zh : item.en;
      }
      _menuZh = zh;
    }
    _summary = summaryText;
    tray.setTooltip(
      summaryText == null
          ? (zh ? 'Liftgate 侧边栏' : 'Liftgate Sidebar')
          : 'Liftgate · $summaryText',
    );
  }

  @override
  Future<void> quit() async {
    dispose();
    exit(0);
  }

  @override
  void dispose() {
    _layoutTimer?.cancel();
    _blurTimer?.cancel();
    if (Platform.isWindows) _display.setMethodCallHandler(null);
    if (_windowListener case final id?) _window?.removeListener(id);
    if (_displayListener case final id?) _screens.removeListener(id);
    if (_trayListener case final id?) _tray?.removeListener(id);
    for (final action in _actions) {
      action.item.removeListener(action.listener);
    }
    _actions.clear();
    if (_shortcut case final shortcut?) {
      na.ShortcutManager.instance.unregisterWithId(shortcut.id);
    }
    _tray?.setVisible(false);
    if (_appListener case final id?) {
      _app.removeListener(id);
      _app.releaseSingleInstanceLock();
    }
    _window = null;
    _tray = null;
  }
}
