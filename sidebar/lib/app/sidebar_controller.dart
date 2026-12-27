import 'dart:async';

import 'package:flutter/foundation.dart';

import '../config/preferences_store.dart';
import '../config/sidebar_config.dart';
import '../features/desktop/controller.dart';
import '../features/gateway/backend.dart';
import '../features/gateway/gateway_controller.dart';
import '../features/translation/translation_controller.dart';
import '../features/usage/activity_mode.dart';
import '../platform/desktop_shell.dart';
import '../platform/window_move.dart';

enum PanelPage {
  accounts,
  usage,
  settings,
  gateway,
  translation,
  files,
  devices,
  system,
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
  );
  bool get native => _shell is NativeDesktopShell;
  late final translation = TranslationController(
    _store,
    desktop: native ? desktop : null,
  );
  String? incoming;
  String? selection;
  Timer? _expireSelection;
  Future<void> importText(String text, {String? token}) async {
    if (_disposed) return;
    openTranslation();
    if (translation.editor.text.isNotEmpty && translation.editor.text != text) {
      incoming = text;
      selection = token;
      notifyListeners();
    } else {
      translation.fill(text, token);
    }
  }

  void resolveImport(bool replace) {
    if (replace && incoming != null) translation.fill(incoming!, selection);
    incoming = selection = null;
    notifyListeners();
  }

  void openFiles() {
    showPage(PanelPage.files);
    setExpanded(true);
  }

  void openSystem() {
    showPage(PanelPage.system);
    setExpanded(true);
  }

  void _desktopChanged() {
    if (_disposed) return;
    if (page == PanelPage.devices && desktop.link == null) {
      _pages.remove(PanelPage.devices);
    }
    if (_shell case final NativeDesktopShell shell) {
      shell.setWide(
        desktop.wide &&
            [
              PanelPage.translation,
              PanelPage.files,
              PanelPage.devices,
              PanelPage.system,
            ].contains(page),
      );
    }
    _syncTraySummary();
    notifyListeners();
  }

  bool get selectionEnabled =>
      _shell is NativeDesktopShell && _shell.selectionEnabled;
  String get selectionKey =>
      _shell is NativeDesktopShell ? _shell.selectionKey : 'U';
  void bindSelection(String next) {
    if (_shell case final NativeDesktopShell shell) {
      final previous = shell.selectionKey;
      if (next == previous ||
          next == 'L' ||
          !RegExp(r'^[A-Z]$').hasMatch(next)) {
        return;
      }
      shell.selectionKey = next;
      if (shell.selectionEnabled && !shell.configureSelection(true)) {
        shell.selectionKey = previous;
        shell.configureSelection(true);
        showToast(zh ? '快捷键不可用' : 'Shortcut unavailable');
      } else {
        try {
          _store?.update((p) => p['selection_key'] = next);
        } catch (_) {
          showToast(zh ? '无法保存' : 'Could not save');
        }
      }
      notifyListeners();
    }
  }

  void toggleSelection(bool enabled) {
    if (_shell case final NativeDesktopShell shell) {
      shell.ownsDesktop = desktop.owner;
      if (!shell.configureSelection(enabled)) {
        showToast(zh ? '快捷键不可用' : 'Shortcut unavailable');
        return;
      }
      try {
        _store?.update((p) => p['selection_enabled'] = enabled);
      } catch (_) {
        showToast(zh ? '无法保存' : 'Could not save');
      }
      notifyListeners();
    }
  }

  int _lockEpoch = 0;
  Future<void> captureText() async {
    final epoch = _lockEpoch;
    try {
      final text = await DesktopController.platform.invokeMethod<String>('ocr');
      if (epoch != _lockEpoch || _disposed) return;
      if (text != null && text.trim().isNotEmpty) {
        await importText(text);
        return;
      }
    } catch (_) {
      /* The screen picker can be cancelled or denied. */
    }
    showToast(zh ? '未识别到文字' : 'No text recognized');
  }

  Future<void> selectText() async {
    final epoch = _lockEpoch;
    final check = await desktop.call({'selection_allowed': desktop.excluded});
    if (_disposed ||
        epoch != _lockEpoch ||
        check?['allowed'] != true ||
        !selectionEnabled) {
      return;
    }
    try {
      final data = await DesktopController.platform
          .invokeMapMethod<String, dynamic>('selection');
      if (data?['text'] case final String text) {
        if (_disposed || epoch != _lockEpoch || !selectionEnabled) return;
        _expireSelection?.cancel();
        _expireSelection = Timer(const Duration(minutes: 2), () {
          selection = null;
          translation.expireSelection();
          unawaited(
            DesktopController.platform
                .invokeMethod<void>('discard')
                .catchError((_) {}),
          );
        });
        await importText(text, token: data?['token']);
        return;
      }
    } catch (_) {
      /* A missing or protected selection remains manual. */
    }
    openTranslation();
    showToast(zh ? '无法获取选区，请手动粘贴' : 'No selection. Paste manually.');
  }

  void setDrop(bool hover) {
    if (_disposed) return;
    desktop.changeHover(hover);
    if (_shell case final NativeDesktopShell shell) shell.setDrop(hover);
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
    // An explicit launch must always reveal something, even in tray mode.
    if (!_prefs.showCompactBar) _expanded = true;
    _prefs = _prefs.copyWith(
      dockPlacement: launchConfig.initialEdge,
      locale: launchConfig.initialLocale,
      clearTargetOverride:
          launchConfig.listen != null || launchConfig.remote != null,
    );
    if (_shell case final NativeDesktopShell shell) {
      await desktop.run('claim');
      if (_disposed) return;
      desktop.addListener(_desktopChanged);
      shell.ownsDesktop = desktop.owner;
      shell.onSelection = selectText;
      shell.onLock = () {
        _lockEpoch++;
        _expireSelection?.cancel();
        incoming = selection = null;
        translation.lock();
        unawaited(
          DesktopController.platform
              .invokeMethod<void>('discard')
              .catchError((_) {}),
        );
        setExpanded(false);
        unawaited(desktop.run('pause'));
      };
      final key = _store?.read('selection_key');
      if (key is String && key != 'L' && RegExp(r'^[A-Z]$').hasMatch(key)) {
        shell.selectionKey = key;
      }
      shell.selectionEnabled = _store?.read('selection_enabled') == true;
    }
    await _shell.initialize(
      placement: _prefs.dockPlacement,
      expanded: _expanded,
      zh: zh,
      onToggle: toggleExpanded,
      onBlur: _handleWindowBlur,
      actions: [
        (zh: '翻译', en: 'Translate', run: openTranslation),
        (zh: '文件与设备', en: 'Files and devices', run: openFiles),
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

  void setExpanded(bool next) {
    if (_disposed || _expanded == next) return;
    _expanded = next;
    if (!next) {
      if (page == PanelPage.translation) {
        translation.focus.unfocus();
      } else if (page != PanelPage.files && page != PanelPage.devices) {
        _pages.length = 1;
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
        desktop.hover ||
        desktop.confirming ||
        page == PanelPage.devices ||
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
    setExpanded(true);
    unawaited(translation.refresh());
  }

  void showPage(PanelPage next) {
    if (page == next) return;
    if (_shell case final NativeDesktopShell shell) {
      shell.setWide(
        desktop.wide &&
            [
              PanelPage.files,
              PanelPage.devices,
              PanelPage.translation,
              PanelPage.system,
            ].contains(next),
      );
    }
    final index = _pages.indexOf(next);
    if (index >= 0) {
      _pages.length = index + 1;
    } else {
      if (next == PanelPage.usage) _usageSource = _currentSource;
      _pages.add(next);
    }
    notifyListeners();
  }

  void back() {
    if (_pages.length > 1) {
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
    translation.dispose();
    desktop.dispose();
    gateway.dispose();
    _toastTimer?.cancel();
    _shell.dispose();
    super.dispose();
  }
}
