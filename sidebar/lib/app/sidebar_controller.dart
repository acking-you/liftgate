import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart' show PlatformException;

import '../config/preferences_store.dart';
import '../config/sidebar_config.dart';
import '../features/desktop/controller.dart';
import '../features/gateway/backend.dart';
import '../features/gateway/gateway_controller.dart';
import '../features/translation/translation_controller.dart';
import '../features/usage/activity_mode.dart';
import '../platform/desktop_shell.dart';
import '../platform/window_move.dart';
import '../platform/translation_shortcut.dart';

enum PanelPage {
  accounts,
  usage,
  settings,
  gateway,
  translation,
  files,
  devices,
  input,
  system;

  bool get supportsWide => switch (this) {
    translation || files || devices || input || system => true,
    _ => false,
  };
}

/// Coordinates desktop presentation, navigation and preferences. Features
/// own their own clients, pending operations and timers.
class SidebarController extends ChangeNotifier {
  SidebarController({
    required this.launchConfig,
    required this._shell,
    required SidebarBackend Function() createBackend,
    bool persistPrefs = true,
    this.systemIsZhResolver,
  }) : _expanded = launchConfig.startExpanded,
       _store = persistPrefs
           ? PreferencesStore(launchConfig.sidebarDirectory)
           : null {
    gateway = GatewayController(
      createBackend: createBackend,
      isChinese: () => zh,
      showToast: showToast,
    )..addListener(_gatewayChanged);
  }

  final SidebarLaunchConfig launchConfig;
  final DesktopShell _shell;
  WindowMover? get mover =>
      _shell is WindowMover ? _shell as WindowMover : null;
  final PreferencesStore? _store;
  final bool Function()? systemIsZhResolver;
  late final GatewayController gateway;
  late final desktop = DesktopController(
    _store,
    () => zh,
    showToast,
    launchConfig,
    () => setExpanded(false, keepPage: true),
  );
  bool get native => _shell is NativeDesktopShell;
  late final translation = TranslationController(
    _store,
    desktop: native ? desktop : null,
  );
  // A read-only selection has no replacement token, but still expires.
  ({String text, String? token, bool fromSelection})? _pending;
  bool get hasIncoming => _pending != null;
  Timer? _expireSelection;

  void importText(String text, {String? token, bool fromSelection = false}) {
    if (_disposed) return;
    openTranslation();
    _pending = (text: text, token: token, fromSelection: fromSelection);
    if (translation.editor.text.isEmpty ||
        translation.editor.text == text ||
        (fromSelection &&
            translation.selectionDraft &&
            !translation.composing)) {
      resolveImport(true);
    } else {
      notifyListeners();
    }
  }

  void resolveImport(bool replace) {
    final pending = _pending;
    _pending = null;
    if (replace && pending != null) {
      translation.fill(pending.text, pending.token, pending.fromSelection);
      if (pending.fromSelection && selectionEnabled && autoTranslate) {
        translation.translateSelection();
      }
    }
    notifyListeners();
  }

  void openFiles() => showPage(PanelPage.files);
  void openDevices() => showPage(PanelPage.devices);
  void openInput() {
    showPage(PanelPage.input);
    if (desktop.input == null && desktop.supportsInput) {
      unawaited(desktop.inputAction('start'));
    }
  }

  void openSystem() => showPage(PanelPage.system);

  void _desktopChanged() {
    if (_disposed) return;
    if (_shell case final NativeDesktopShell shell) {
      if (!shell.ownsDesktop && desktop.owner) {
        shell.ownsDesktop = true;
        _startInteractions();
      }
      shell.setWide(desktop.wide && page.supportsWide);
    }
    _syncTraySummary();
    notifyListeners();
  }

  final shortcut = TranslationShortcut();
  bool selectionEnabled = true;
  bool autoTranslate = true;
  bool needsAccessibility = false;
  bool _selecting = false;
  void toggleAutoTranslate(bool enabled) {
    try {
      _store?.update((p) => p['auto_translate_selection'] = enabled);
      autoTranslate = enabled;
      if (!enabled) translation.cancelSelectionSubmission();
      notifyListeners();
    } catch (_) {
      showToast(zh ? '无法保存' : 'Could not save');
    }
  }

  bool recordingShortcut = false;
  bool dragHints = true;

  void _startInteractions() {
    if (!desktop.connectable) return;
    bindShortcut(shortcut.accelerator, persist: false);
    if (dragHints) unawaited(_applyDragHints(true, startup: true));
  }

  void _translateShortcut() {
    if (_disposed || recordingShortcut) return;
    if (selectionEnabled && _shell is NativeDesktopShell) {
      unawaited(selectText());
    } else {
      openTranslation();
    }
  }

  void bindShortcut(String value, {bool persist = true}) {
    try {
      final bound = shortcut.bind(
        value,
        _translateShortcut,
        save: persist ? _store : null,
      );
      if (!persist) return;
      if (bound) {
        notifyListeners();
      } else {
        showToast(zh ? '快捷键已被占用，请换一个组合' : 'Shortcut unavailable. Try another.');
      }
    } catch (_) {
      if (persist) showToast(zh ? '无法保存快捷键' : 'Could not save shortcut');
    }
  }

  void toggleSelection(bool enabled) {
    try {
      _store?.update((p) {
        p['selection_enabled'] = enabled;
      });
      selectionEnabled = enabled;
      if (!enabled) {
        needsAccessibility = false;
        _lockEpoch++;
        _discardSelection();
      }
      notifyListeners();
    } catch (_) {
      showToast(zh ? '无法保存' : 'Could not save');
    }
  }

  bool _savingDragHints = false, dragUnavailable = false;

  Future<void> toggleDragHints(bool enabled) => _applyDragHints(enabled);

  Future<void> _applyDragHints(bool enabled, {bool startup = false}) async {
    if (_disposed || _savingDragHints || (!startup && enabled == dragHints)) {
      return;
    }
    final prefs = startup ? null : _store;
    _savingDragHints = true;
    try {
      // A failed lock or write must not change the live watcher. Remember
      // the saved value separately as another instance can edit this file.
      Object? previous;
      prefs?.update((p) {
        previous = p['drag_hints'];
        p['drag_hints'] = enabled;
      });
      try {
        await _shell.watchDrags(enabled);
      } catch (_) {
        if (enabled) {
          dragHints = false;
          dragUnavailable = true;
        }
        prefs?.update((p) {
          if (p['drag_hints'] != enabled) return;
          if (previous == null) {
            p.remove('drag_hints');
          } else {
            p['drag_hints'] = previous;
          }
        });
        rethrow;
      }
      if (_disposed) return;
      dragHints = enabled;
      dragUnavailable = false;
      if (!enabled) finishDrop();
      notifyListeners();
    } catch (_) {
      if (!_disposed) {
        showToast(zh ? '无法设置拖放提示' : 'Could not change drop hints');
      }
    } finally {
      _savingDragHints = false;
    }
  }

  int _lockEpoch = 0;

  void _discardSelection() {
    _expireSelection?.cancel();
    if (_pending?.fromSelection == true) _pending = null;
    translation.cancelSelectionSubmission();
    translation.expireSelection();
    unawaited(
      DesktopController.platform
          .invokeMethod<void>('discard')
          .catchError((_) {}),
    );
  }

  Future<void> captureText() async {
    final epoch = _lockEpoch;
    try {
      final text = await DesktopController.platform.invokeMethod<String>('ocr');
      if (epoch != _lockEpoch || _disposed) return;
      if (text != null && text.trim().isNotEmpty) {
        importText(text);
        return;
      }
    } catch (_) {
      /* The screen picker can be cancelled or denied. */
    }
    if (_disposed || epoch != _lockEpoch) return;
    showToast(zh ? '未识别到文字' : 'No text recognized');
  }

  Future<void> selectText() async {
    if (_selecting || !selectionEnabled) return;
    _selecting = true;
    final epoch = _lockEpoch;
    final target = gateway.target;
    bool current() =>
        !_disposed &&
        epoch == _lockEpoch &&
        selectionEnabled &&
        gateway.target == target;
    Future<int?> source() async {
      final check = await desktop.call({'selection_allowed': desktop.excluded});
      return check?['pid'] as int?;
    }

    try {
      final pid = await source();
      if (!current()) return;
      needsAccessibility = false;
      if (pid == null) {
        openTranslation();
        return;
      }
      Map<String, dynamic>? data;
      try {
        data = await DesktopController.platform.invokeMapMethod(
          'selection',
          '$pid',
        );
      } on PlatformException {
        // No verified selection. Never use whatever was already copied.
      }
      if (!current()) return;
      needsAccessibility = data?['permission'] == true;
      if (data?['copy'] == true) {
        data = await desktop.call({
          'copy_selection': {'pid': pid, 'excluded': desktop.excluded},
        });
      }
      if (!current() || await source() != pid || !current()) return;
      if (data?['text'] case final String text
          when text.trim().isNotEmpty && text.runes.length <= 8000) {
        _expireSelection?.cancel();
        _expireSelection = Timer(const Duration(minutes: 2), () {
          _discardSelection();
          notifyListeners();
        });
        importText(text, token: data?['token'], fromSelection: true);
      } else {
        openTranslation();
        if (!needsAccessibility) {
          showToast(
            zh ? '未获取到选中文字，可手动输入' : 'No selection. Type or paste text.',
          );
        }
      }
    } finally {
      _selecting = false;
    }
  }

  Timer? _dropEnd;

  void setDrag(bool active) {
    if (_disposed) return;
    _dropEnd?.cancel();
    if (!active) {
      // Native drag end and desktop_drop's leave can precede the drop.
      if (desktop.dragging) {
        _dropEnd = Timer(const Duration(milliseconds: 240), finishDrop);
      }
    } else if (!desktop.dragging) {
      desktop.dragging = true;
      _updateDrop();
    }
  }

  void finishDrop() {
    _dropEnd?.cancel();
    if (_disposed || !desktop.showDrop) return;
    desktop.dragging = desktop.hover = false;
    _updateDrop();
  }

  void setDrop(bool hover) {
    if (_disposed || desktop.hover == hover) return;
    // A second drag can reach the target before its native start event.
    if (hover && _dropEnd?.isActive == true) {
      _dropEnd!.cancel();
      desktop.dragging = false;
    }
    desktop.hover = hover;
    _updateDrop();
  }

  void _updateDrop() {
    if (_shell case final NativeDesktopShell shell) {
      shell.setDrop(desktop.showDrop);
    }
    notifyListeners();
  }

  final _pages = [PanelPage.accounts];
  SidebarPrefs _prefs = const SidebarPrefs();
  bool _expanded;
  bool _disposed = false;
  ActivityMode _activityMode = ActivityMode.daily;
  String? _toastMessage;
  Timer? _toastTimer;
  (String?, String?)? _usageSource;
  (String?, String?) get _currentSource =>
      (gateway.snapshot?.gateway.baseUrl, gateway.selectedInstance?.id);

  SidebarPrefs get prefs => _prefs;
  bool get expanded => _expanded;
  String? get shortcutHint => _shell.shortcutHint;
  PanelPage get page => _pages.last;
  ActivityMode get activityMode => _activityMode;
  String? get toastMessage => _toastMessage;
  bool get zh =>
      _prefs.locale.resolveIsZh(systemIsZhOverride: systemIsZhResolver?.call());
  DockPlacement get resolvedPlacement => _prefs.dockPlacement.resolvedForHost();

  Future<void> initialize() async {
    _prefs = _store?.load() ?? const SidebarPrefs();
    dragHints = _store?.read('drag_hints') != false;
    // An explicit launch must always reveal something, even in tray mode.
    if (!_prefs.showCompactBar) _expanded = true;
    _prefs = _prefs.copyWith(
      dockPlacement: launchConfig.initialEdge,
      locale: launchConfig.initialLocale,
      clearTargetOverride:
          launchConfig.listen != null || launchConfig.remote != null,
    );
    if (_shell case final NativeDesktopShell shell) {
      desktop.sessionActive = shell.sessionActive;
      shell.onDrag = setDrag;
      final selection = _store?.selectionPreferences();
      selectionEnabled = selection?.enabled ?? false;
      autoTranslate = selection?.automatic ?? false;
      shortcut.load(_store);
      shell.onSessionLock = (locked) {
        if (!locked) {
          desktop.session(false);
          return;
        }
        _lockEpoch++;
        finishDrop();
        _discardSelection();
        _pending = null;
        translation.lock();
        setExpanded(false);
        desktop.session(true);
      };
      await desktop.claim();
      if (_disposed) return;
      desktop.addListener(_desktopChanged);
      shell.ownsDesktop = desktop.owner;
    }
    await _shell.initialize(
      placement: _prefs.dockPlacement,
      expanded: _expanded,
      zh: zh,
      onToggle: toggleExpanded,
      onBlur: _handleWindowBlur,
      actions: [
        (zh: '翻译', en: 'Translate', run: openTranslation),
        (zh: '发送文件', en: 'Send files', run: openFiles),
        if (desktop.connectable) ...[
          (zh: '设备与剪贴板', en: 'Devices & clipboard', run: openDevices),
          if (desktop.supportsInput)
            (zh: '鼠标与键盘', en: 'Mouse & keyboard', run: openInput),
          (zh: '系统与权限', en: 'System & permissions', run: openSystem),
        ],
        (
          zh: '暂停剪贴板、键鼠与唤醒',
          en: 'Pause clipboard, input and wake',
          run: () => desktop.run('pause'),
        ),
        (
          zh: '打开 Web 控制台',
          en: 'Open Web Dashboard',
          run: () => gateway.openWebRoute('/overview'),
        ),
        (
          zh: '用量与配额',
          en: 'Usage & Quota',
          run: () => gateway.openWebRoute('/usage'),
        ),
        (
          zh: '账号与实例',
          en: 'Providers & Accounts',
          run: () => gateway.openWebRoute('/providers'),
        ),
        (
          zh: '立即刷新配额',
          en: 'Refresh Quota',
          run: () => gateway.refresh(forceQuota: true),
        ),
      ],
      onQuit: quitApp,
    );
    if (_disposed) return;

    if (native && desktop.owner) {
      _startInteractions();
    }
    await gateway.start(
      target: _prefs.targetOverride,
      interval: _prefs.refreshSeconds,
    );
  }

  void _gatewayChanged() {
    translation.attach(gateway.translations, gateway.target);
    if (page == PanelPage.translation &&
        translation.model == null &&
        translation.catalogError == null) {
      unawaited(translation.refresh());
    }
    if (_pages.contains(PanelPage.usage) &&
        (gateway.snapshot?.gateway.connected != true ||
            _currentSource != _usageSource)) {
      _pages.remove(PanelPage.usage);
    }
    _syncTraySummary();
    notifyListeners();
  }

  void _syncTraySummary() {
    final snap = gateway.snapshot;
    final overview = snap?.overview;
    final quota = overview?.primaryQuota;
    final summary = switch (snap?.gateway.connected) {
      null => null,
      false => zh ? '离线' : 'Offline',
      true when quota != null => '${quota.remainingPct.round()}%',
      true => '${overview!.loggedInCount}/${overview.totalCount}',
    };
    unawaited(
      _shell.updateTraySummary(
        desktop.summary.isEmpty ? summary : desktop.summary,
        zh: zh,
      ),
    );
  }

  void reopen(SidebarLaunchConfig config) {
    if (_disposed) return;
    _prefs = _prefs.copyWith(
      dockPlacement: config.initialEdge,
      locale: config.initialLocale,
    );
    _syncTraySummary();
    if (!_expanded) {
      setExpanded(true);
    } else {
      notifyListeners();
      unawaited(
        _shell.applyLayout(placement: _prefs.dockPlacement, expanded: true),
      );
    }
  }

  void toggleExpanded() {
    setExpanded(!_expanded);
  }

  void setExpanded(bool next, {bool keepPage = false}) {
    if (_disposed || _expanded == next) return;
    _expanded = next;
    if (!next) {
      if (page == PanelPage.translation) {
        translation.cancelSelectionSubmission();
        translation.focus.unfocus();
      } else if (!keepPage &&
          page != PanelPage.files &&
          page != PanelPage.devices) {
        _pages.length = 1;
        if (_shell case final NativeDesktopShell shell) shell.setWide(false);
      }
    }
    notifyListeners();
    if (!next && !_prefs.showCompactBar) {
      _shell.hide();
      return;
    }
    unawaited(
      _shell.applyLayout(placement: _prefs.dockPlacement, expanded: _expanded),
    );
    if (_expanded && page == PanelPage.accounts) {
      unawaited(gateway.refresh());
    }
  }

  void _handleWindowBlur() {
    if (desktop.picking ||
        desktop.showDrop ||
        desktop.confirming ||
        page == PanelPage.devices ||
        page == PanelPage.input ||
        page == PanelPage.system) {
      return;
    }
    if (page == PanelPage.translation && translation.focus.hasFocus) return;
    if (_expanded && !_prefs.pinned && _prefs.autoCollapseOnBlur) {
      setExpanded(false);
    }
  }

  void openTranslation() {
    showPage(PanelPage.translation);
    if (_shell case final NativeDesktopShell shell) shell.activateEditor();
    // New fields autofocus. A shortcut can also target an existing field.
    if (translation.focus.context != null) translation.focus.requestFocus();
    unawaited(translation.refresh());
  }

  void showPage(PanelPage next) {
    if (page != next) {
      if (page == PanelPage.translation) {
        translation.cancelSelectionSubmission();
      }
      final index = _pages.indexOf(next);
      if (index >= 0) {
        _pages.length = index + 1;
      } else {
        if (next == PanelPage.usage) _usageSource = _currentSource;
        _pages.add(next);
      }
      if (_shell case final NativeDesktopShell shell) {
        shell.setWide(desktop.wide && next.supportsWide);
      }
      if (_expanded) notifyListeners();
    }
    setExpanded(true);
  }

  void back() {
    if (_pages.length > 1) {
      if (page == PanelPage.translation) {
        translation.cancelSelectionSubmission();
      }
      _pages.removeLast();
      _desktopChanged();
    } else if (gateway.selectedInstance != null) {
      gateway.selectInstance(null);
    } else {
      setExpanded(false);
    }
  }

  void setActivityMode(ActivityMode mode) {
    if (_activityMode == mode) return;
    _activityMode = mode;
    notifyListeners();
  }

  void togglePinned() {
    _updatePrefs(_prefs.copyWith(pinned: !_prefs.pinned));
  }

  void setDockPlacement(DockPlacement placement) {
    mover?.resetPosition();
    _updatePrefs(_prefs.copyWith(dockPlacement: placement));
    unawaited(_shell.applyLayout(placement: placement, expanded: _expanded));
  }

  void setAutoCollapseOnBlur(bool enabled) {
    _updatePrefs(_prefs.copyWith(autoCollapseOnBlur: enabled));
  }

  void setShowCompactBar(bool show) {
    _updatePrefs(_prefs.copyWith(showCompactBar: show));
    if (!show && !_expanded) _shell.hide();
  }

  void setLocale(SidebarLocale locale) {
    _updatePrefs(_prefs.copyWith(locale: locale));
    _syncTraySummary();
  }

  void handleSystemLocalesChanged() {
    if (_disposed || _prefs.locale != SidebarLocale.auto) return;
    notifyListeners();
    _syncTraySummary();
  }

  void setShowOfflineInstances(bool show) {
    _updatePrefs(_prefs.copyWith(showOfflineInstances: show));
  }

  void setRefreshSeconds(int seconds) {
    _updatePrefs(_prefs.copyWith(refreshSeconds: seconds.clamp(10, 300)));
    gateway.setInterval(_prefs.refreshSeconds);
  }

  Future<void> switchGatewayTarget(String? targetId) {
    _pages.remove(PanelPage.gateway);
    _toastTimer?.cancel();
    _toastMessage = null;
    final pending = gateway.switchTarget(targetId);
    _updatePrefs(
      _prefs.copyWith(
        targetOverride: targetId,
        clearTargetOverride: targetId == null,
      ),
    );
    return pending;
  }

  void showToast(String message) {
    _toastMessage = message;
    _toastTimer?.cancel();
    _toastTimer = Timer(const Duration(seconds: 3), () {
      if (!_disposed) {
        _toastMessage = null;
        notifyListeners();
      }
    });
    notifyListeners();
  }

  Future<void> quitApp() async {
    if (_disposed) return;
    if (native) await desktop.run('quit');
    dispose();
    await _shell.quit();
  }

  void _updatePrefs(SidebarPrefs next) {
    final previous = _prefs;
    _prefs = next;
    try {
      _store?.save(previous, next);
    } catch (_) {
      showToast(zh ? '无法保存设置' : 'Could not save preferences');
      return;
    }
    notifyListeners();
  }

  @override
  void dispose() {
    _disposed = true;
    _expireSelection?.cancel();
    _dropEnd?.cancel();
    shortcut.dispose();
    translation.dispose();
    desktop.dispose();
    gateway.dispose();
    _toastTimer?.cancel();
    _shell.dispose();
    super.dispose();
  }
}
