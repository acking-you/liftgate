import 'dart:async';

import 'package:flutter/foundation.dart';

import '../config/preferences_store.dart';
import '../config/sidebar_config.dart';
import '../features/gateway/backend.dart';
import '../features/gateway/gateway_controller.dart';
import '../features/translation/translation_controller.dart';
import '../features/usage/activity_mode.dart';
import '../platform/desktop_shell.dart';
import '../platform/window_move.dart';

enum PanelPage { accounts, usage, settings, gateway, translation }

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
  late final translation = TranslationController(_store);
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
    await _shell.initialize(
      placement: _prefs.dockPlacement,
      expanded: _expanded,
      zh: zh,
      onToggle: toggleExpanded,
      onBlur: _handleWindowBlur,
      actions: [
        (zh: '翻译', en: 'Translate', run: openTranslation),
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
    unawaited(_shell.updateTraySummary(summary, zh: zh));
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
      } else {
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
    if (_expanded && page != PanelPage.translation) {
      unawaited(gateway.refresh());
    }
  }

  void _handleWindowBlur() {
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
      notifyListeners();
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
    translation.dispose();
    gateway.dispose();
    _toastTimer?.cancel();
    _shell.dispose();
    super.dispose();
  }
}
