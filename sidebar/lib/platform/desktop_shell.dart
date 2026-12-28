import 'dart:async';
import 'dart:io';
import 'dart:math' as math;

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';
import 'package:nativeapi/nativeapi.dart' as na;
import 'package:nativeapi_flutter/nativeapi_flutter.dart'
    show ColorToNative, ImageAsset, RectToNative;

import '../config/sidebar_config.dart';
import '../config/preferences_store.dart';
import 'window_move.dart';

typedef TrayAction = ({String zh, String en, VoidCallback run});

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
    required List<TrayAction> actions,
    required VoidCallback onQuit,
  });

  Future<void> applyLayout({
    required DockPlacement placement,
    required bool expanded,
    bool updateFocus = true,
  });

  Future<void> updateTraySummary(String? summaryText, {required bool zh});

  Future<void> watchDrags(bool enabled);

  void hide();

  /// End the process after the app has disposed features and native handles.
  Future<void> quit();

  void dispose();
}

class NativeDesktopShell implements DesktopShell, WindowMover {
  PreferencesStore? _store;
  late String _positionKey;
  WindowAnchor? _anchor;
  Offset? _offset;
  @override
  bool moving = false;

  // Flutter globalPosition is in logical pixels relative to this window.
  // Use the mouse event itself, not a later system cursor sample. AppKit can
  // coalesce events and remote pointers need not move the hardware cursor.
  @override
  void prepareMove(Offset local) {
    _offset = local;
  }

  @override
  void move(Offset local) {
    final offset = _offset;
    final win = _window;
    if (offset == null || _hidden || win == null) return;
    moving = true;
    _blurTimer?.cancel();
    final position = win.position;
    final delta = local - offset;
    win.position = na.Point(x: position.x + delta.dx, y: position.y + delta.dy);
  }

  @override
  void finishMove({bool cancel = false}) {
    _offset = null;
    if (!moving) return;
    moving = false;
    if (!cancel && !_hidden && _window != null) {
      final bounds = _window!.bounds;
      _displayId = null;
      final area = _workArea(
        Offset(bounds.x + bounds.width / 2, bounds.y + bounds.height / 2),
      );
      if (area != null) {
        final upper = bounds.y + bounds.height / 2 <= area.center.dy;
        final half = _placement.resolvedForHost() == DockPlacement.top
            ? 17.0
            : 19.0;
        final grip = bounds.y + (upper ? half : bounds.height - half);
        _anchor = WindowAnchor(
          _displayId!,
          ((bounds.x + bounds.width / 2 - area.left) / area.width).clamp(
            0.0,
            1.0,
          ),
          ((grip - area.top) / area.height).clamp(0.0, 1.0),
          upper,
        );
        _savePosition();
      }
    }
    _scheduleLayout(Duration.zero);
  }

  void _savePosition() {
    try {
      _store?.update((prefs) {
        if (_anchor case final anchor?) {
          prefs[_positionKey] = anchor.encode();
        } else {
          prefs.remove(_positionKey);
        }
      });
    } on Exception {
      // A read-only state directory still permits moving this window.
    }
  }

  @override
  void resetPosition() {
    _anchor = null;
    _displayId = null;
    _savePosition();
    _scheduleLayout(Duration.zero);
  }

  static const _display = MethodChannel('liftgate/sidebar/display');
  static const _app = na.Application.instance;
  static const _screens = na.DisplayManager.instance;

  na.Window? _window;
  na.TrayIcon? _tray;
  na.Shortcut? _shortcut;
  bool ownsDesktop = false;
  ValueChanged<bool>? onSessionLock;
  bool _locked = false, _disconnected = false;
  void _session(na.SystemSessionChangeReason reason) {
    switch (reason) {
      case na.SystemSessionChangeReason.sessionLock:
      case na.SystemSessionChangeReason.sessionLogoff:
        _locked = true;
      case na.SystemSessionChangeReason.sessionUnlock:
      case na.SystemSessionChangeReason.sessionLogon:
        _locked = false;
      case na.SystemSessionChangeReason.consoleDisconnect:
      case na.SystemSessionChangeReason.remoteDisconnect:
        _disconnected = true;
      case na.SystemSessionChangeReason.consoleConnect:
      case na.SystemSessionChangeReason.remoteConnect:
        _disconnected = false;
      default:
        return;
    }
    onSessionLock?.call(_locked || _disconnected);
  }

  // Session notifications report changes only. Query the initial state
  // after claiming, even when no lock event reached this process.
  Future<bool> sessionActive() async {
    if (_locked || _disconnected) return false;
    if (!Platform.isWindows && !Platform.isMacOS) return true;
    try {
      return await _interaction.invokeMethod<bool>('sessionActive') == true;
    } on PlatformException {
      return false;
    } on MissingPluginException {
      return false;
    }
  }

  ValueChanged<bool>? onDrag;
  static const _interaction = MethodChannel('liftgate/sidebar/interaction');

  @override
  Future<void> watchDrags(bool enabled) async {
    if (!Platform.isWindows && !Platform.isMacOS) return;
    await _interaction.invokeMethod<void>('watch', enabled);
  }

  bool get focused => _window?.isFocused == true;

  void activateEditor() {
    final win = _window;
    if (win == null || !_expanded || _hidden) return;
    _blurTimer?.cancel();
    if (!win.isFocused) win.focus();
    if (Platform.isMacOS || Platform.isWindows) {
      unawaited(_interaction.invokeMethod<void>('focus'));
    }
  }

  Timer? _followDrag;
  na.DisplayId? _dragDisplay;
  bool _wide = false, _drop = false;
  void setWide(bool v) {
    if (v != _wide) {
      _wide = v;
      _scheduleLayout(Duration.zero);
    }
  }

  void setDrop(bool v) {
    if (v == _drop) return;
    _drop = v;
    _followDrag?.cancel();
    _dragDisplay = null;
    if (!v && _hidden) {
      _window?.hide();
      return;
    }
    // Only sample during a drag. Keep the original window anchor intact
    // when the cursor crosses displays, including different DPI scales.
    if (v && _screens.getAll().length > 1) {
      _followDrag = Timer.periodic(const Duration(milliseconds: 80), (_) {
        if (_cursorDisplay() != _dragDisplay) _placeDrop();
      });
    }
    _placeDrop();
  }

  void _placeDrop() {
    if (_drop) _dragDisplay = _cursorDisplay();
    unawaited(
      applyLayout(
        placement: _placement,
        expanded: _expanded,
        updateFocus: false,
      ),
    );
  }

  na.DisplayId? _cursorDisplay() {
    final cursor = _screens.getCursorPosition();
    return _screens
        .getAll()
        .where((d) => _contains(d, Offset(cursor.x, cursor.y)))
        .firstOrNull
        ?.id;
  }

  bool _contains(na.Display d, Offset p) => Rect.fromLTWH(
    d.position.x,
    d.position.y,
    d.size.width,
    d.size.height,
  ).contains(p);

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
    _store = PreferencesStore(dir);
    _positionKey = 'position:${config.listen ?? ""}:${config.remote ?? ""}';
    if (config.initialEdge == null) {
      _anchor = WindowAnchor.decode(_store!.read(_positionKey));
      _displayId = _anchor?.display;
    }
    final options = [
      if (config.initialEdge case final edge?) '--edge=${edge.toWire()}',
      if (config.initialLocale case final lang?) '--lang=${lang.toWire()}',
    ];
    if (!_app.requestSingleInstanceLock(id, options)) return false;
    _appListener = _app.addListener((event) {
      if (event is na.ApplicationSystemSessionChangedEvent) {
        _session(event.sessionChangeReason);
      } else if (event is na.ApplicationSecondInstanceEvent) {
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
    required List<TrayAction> actions,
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
            if (_expanded && !moving && !win.isFocused) onBlur();
          });
        } else if (event is na.WindowScaleFactorChangedEvent) {
          _scheduleLayout();
        }
      });
      _displayListener = _screens.addListener((_) => _scheduleLayout());
      if (Platform.isMacOS || Platform.isWindows) {
        _interaction.setMethodCallHandler((call) async {
          if (call.method == 'drag' && (!moving || call.arguments != true)) {
            onDrag?.call(call.arguments == true);
          }
        });
      }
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
      if (!_expanded && _anchor == null) _displayId = null;
      onToggle();
    }

    final accelerator = Platform.isMacOS ? 'Cmd+Shift+L' : 'Ctrl+Shift+L';
    try {
      final shortcuts = na.ShortcutManager.instance;
      if (ownsDesktop && shortcuts.isSupported()) {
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
      for (final item in actions) {
        action(item.zh, item.en, item.run);
      }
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
    finishMove(cancel: true);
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
    if (_hidden && !expanded && !_drop) return;
    final revealing = _hidden && _window?.isVisible == false;
    if (expanded) _hidden = false;
    _placement = placement;
    _expanded = expanded;
    final win = _window;
    if (win == null || moving) return;
    // AppKit pumps Flutter messages while waiting for a matching frame.
    // A nested resize would replace that frame and stall the outer resize.
    _layoutPending = true;
    _focusPending |= updateFocus;
    if (_settingBounds) return;
    _settingBounds = true;
    try {
      // A hidden macOS Flutter view may still have its old Metal drawable.
      // Reattach it before resizing, without showing the previous page.
      if (revealing) {
        if (Platform.isMacOS) win.opacity = 0;
        win.showInactive();
      }
      while (_layoutPending) {
        _layoutPending = false;
        final area = _workArea();
        if (area == null) break;
        final docked = computeWindowRect(
          placement: _placement.resolvedForHost(),
          expanded: _expanded,
          workArea: area,
          expandedHeight: _height,
          wide: _wide,
          drop: _drop,
        );
        final handle = _placement.resolvedForHost() == DockPlacement.top
            ? 34.0
            : 38.0;
        final atAnchor = !_drop || _dragDisplay == _anchor?.display;
        final next = atAnchor
            ? _anchor?.place(area, docked.size, handle) ?? docked
            : docked;
        final old = win.bounds;
        if (old.x != next.left ||
            old.y != next.top ||
            old.width != next.width ||
            old.height != next.height) {
          win.bounds = next.toNative();
        }
      }
    } finally {
      if (revealing && Platform.isMacOS) win.opacity = 1;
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

  Rect? _workArea([Offset? point]) {
    final displays = _screens.getAll();
    if (displays.isEmpty) return null;
    final cursor = _screens.getCursorPosition();
    final wanted = _dragDisplay ?? _displayId;
    final position = point ?? Offset(cursor.x, cursor.y);
    final display =
        displays.where((d) => d.id == wanted).firstOrNull ??
        displays.where((d) => _contains(d, position)).firstOrNull ??
        _screens.getPrimary() ??
        displays.first;
    if (!_drop) _displayId = display.id;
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
    bool wide = false,
    bool drop = false,
  }) {
    final top = placement == DockPlacement.top;
    final size = expanded
        ? Size(wide ? 608 : 412, expandedHeight)
        : drop
        ? const Size(290, 64)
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
    exit(0);
  }

  @override
  void dispose() {
    _layoutTimer?.cancel();
    _followDrag?.cancel();
    _blurTimer?.cancel();
    if (Platform.isWindows) _display.setMethodCallHandler(null);
    if (_windowListener case final id?) _window?.removeListener(id);
    if (_displayListener case final id?) _screens.removeListener(id);
    if (_trayListener case final id?) _tray?.removeListener(id);
    for (final action in _actions) {
      action.item.removeListener(action.listener);
    }
    _actions.clear();
    _interaction.setMethodCallHandler(null);
    if (ownsDesktop) unawaited(watchDrags(false));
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
