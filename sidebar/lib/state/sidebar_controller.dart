import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/foundation.dart';

import '../ffi/sidebar_ffi.dart';
import '../models/sidebar_models.dart';
import '../platform/desktop_shell.dart';

class SidebarController extends ChangeNotifier {
  SidebarController({
    required this.launchConfig,
    required this._shell,
    this._backend,
    this._persistPrefs = true,
    this.systemIsZhResolver,
  })  : _expanded = launchConfig.startExpanded,
        _prefs = SidebarPrefs(
          dockPlacement: launchConfig.initialEdge,
          locale: launchConfig.initialLocale,
        );

  final SidebarLaunchConfig launchConfig;
  final DesktopShell _shell;
  SidebarBackend? _backend;
  final bool _persistPrefs;
  final bool Function()? systemIsZhResolver;

  SidebarPrefs _prefs;
  SidebarSnapshot? _snapshot;
  bool _expanded;
  bool _loading = true;
  bool _refreshingQuota = false;
  bool _startingGateway = false;
  bool _showWebLinks = false;
  bool _showSettings = false;
  String? _selectedInstanceId;
  ActivityMode _activityMode = ActivityMode.daily;
  final Map<String, String> _selectedMeterByInstance = <String, String>{};
  String? _ffiError;
  String? _toastMessage;
  Timer? _pollTimer;
  Timer? _toastTimer;
  bool _disposed = false;

  SidebarPrefs get prefs => _prefs;
  SidebarSnapshot? get snapshot => _snapshot;
  bool get expanded => _expanded;
  bool get loading => _loading;
  bool get refreshingQuota => _refreshingQuota;
  bool get startingGateway => _startingGateway;
  bool get showWebLinks => _showWebLinks;
  bool get showSettings => _showSettings;
  String? get selectedInstanceId => _selectedInstanceId;
  ActivityMode get activityMode => _activityMode;
  String? get ffiError => _ffiError;
  String? get toastMessage => _toastMessage;
  bool get zh => _prefs.locale.resolveIsZh(
        systemIsZhOverride: systemIsZhResolver?.call(),
      );

  DockPlacement get resolvedPlacement => _prefs.dockPlacement.resolvedForHost();

  SidebarInstance? get selectedInstance {
    final snap = _snapshot;
    final id = _selectedInstanceId;
    if (snap == null || id == null) return null;
    for (final inst in snap.instances) {
      if (inst.id == id) return inst;
    }
    return null;
  }

  List<SidebarInstance> get visibleInstances {
    final snap = _snapshot;
    if (snap == null) return const [];
    if (_prefs.showOfflineInstances) return snap.instances;
    return snap.instances.where((i) => i.loggedIn || i.active).toList(growable: false);
  }

  SidebarQuotaMeter? activeMeterFor(SidebarInstance inst) {
    final savedKey = _selectedMeterByInstance[inst.id];
    if (savedKey != null) {
      for (final m in inst.allMeters) {
        if (m.uniqueKey == savedKey) return m;
      }
    }
    return inst.primaryMeter ?? (inst.allMeters.isNotEmpty ? inst.allMeters.first : null);
  }

  Future<void> initialize() async {
    if (_persistPrefs) {
      _loadPrefsFromDisk();
    }
    if (launchConfig.initialEdge != DockPlacement.auto) {
      _prefs = _prefs.copyWith(dockPlacement: launchConfig.initialEdge);
    }
    if (launchConfig.initialLocale != SidebarLocale.auto) {
      _prefs = _prefs.copyWith(locale: launchConfig.initialLocale);
    }

    await _shell.initialize(
      placement: _prefs.dockPlacement,
      expanded: _expanded,
      zh: zh,
      onToggle: toggleExpanded,
      onBlur: _handleWindowBlur,
      onRefreshQuota: () => refresh(forceQuota: true),
      onOpenWeb: openWebRoute,
      onQuit: quitApp,
    );

    if (_backend == null) {
      try {
        _backend = await RustSidebarClient.open(launchConfig);
      } catch (err) {
        _ffiError = err.toString();
        _loading = false;
        notifyListeners();
        return;
      }
    }

    await refresh(cacheOnlyQuota: true);
    // Follow up with a non-cached quota check in the background so fresh numbers populate quickly.
    unawaited(refresh(cacheOnlyQuota: false, silent: true));
    _restartPollTimer();
  }

  void _restartPollTimer() {
    _pollTimer?.cancel();
    _pollTimer = Timer.periodic(
      Duration(seconds: _prefs.refreshSeconds.clamp(10, 300)),
      (_) => unawaited(refresh(cacheOnlyQuota: true, silent: true)),
    );
  }

  Future<void> refresh({
    bool forceQuota = false,
    bool cacheOnlyQuota = false,
    bool silent = false,
  }) async {
    final backend = _backend;
    if (backend == null || _disposed) return;

    if (!silent) {
      _loading = _snapshot == null;
      _refreshingQuota = forceQuota || !cacheOnlyQuota;
      notifyListeners();
    }

    try {
      final snap = await backend.fetchSnapshot(
        refreshQuota: forceQuota,
        cacheOnlyQuota: cacheOnlyQuota && !forceQuota,
        targetOverride: _prefs.targetOverride,
      );
      if (_disposed) return;
      _snapshot = snap;
      _ffiError = null;

      if (_selectedInstanceId != null &&
          !snap.instances.any((i) => i.id == _selectedInstanceId)) {
        _selectedInstanceId = null;
      }
      _syncTraySummary(snap);
    } catch (err) {
      if (_disposed) return;
      _ffiError = err.toString();
    } finally {
      if (!_disposed) {
        _loading = false;
        _refreshingQuota = false;
        notifyListeners();
      }
    }
  }

  void _syncTraySummary(SidebarSnapshot snap) {
    final pill = snap.overview.primaryQuota;
    if (!snap.gateway.connected) {
      unawaited(_shell.updateTraySummary(zh ? '离线' : 'Offline', zh: zh));
      return;
    }
    if (pill != null) {
      final pct = pill.remainingPct.round();
      unawaited(_shell.updateTraySummary('$pct%', zh: zh));
      return;
    }
    unawaited(
      _shell.updateTraySummary(
        '${snap.overview.loggedInCount}/${snap.overview.totalCount}',
        zh: zh,
      ),
    );
  }

  void toggleExpanded() {
    setExpanded(!_expanded);
  }

  void setExpanded(bool next, {bool focusOnExpand = true}) {
    if (_expanded == next) return;
    _expanded = next;
    if (!next) {
      _showWebLinks = false;
      _showSettings = false;
    }
    notifyListeners();
    unawaited(
      _shell.applyLayout(
        placement: _prefs.dockPlacement,
        expanded: _expanded,
        animate: true,
        focusOnExpand: focusOnExpand,
      ),
    );
    if (_expanded) {
      unawaited(refresh(cacheOnlyQuota: true, silent: true));
    }
  }

  void _handleWindowBlur() {
    if (_expanded && !_prefs.pinned && _prefs.autoCollapseOnBlur) {
      setExpanded(false);
    }
  }

  void selectOverview() {
    if (_selectedInstanceId == null) return;
    _selectedInstanceId = null;
    _showWebLinks = false;
    notifyListeners();
  }

  void selectInstance(String instanceId) {
    _selectedInstanceId = instanceId;
    _showWebLinks = false;
    notifyListeners();
  }

  void selectMeter(String instanceId, String meterUniqueKey) {
    _selectedMeterByInstance[instanceId] = meterUniqueKey;
    notifyListeners();
  }

  void setActivityMode(ActivityMode mode) {
    if (_activityMode == mode) return;
    _activityMode = mode;
    notifyListeners();
  }

  void togglePinned() {
    _updatePrefs(_prefs.copyWith(pinned: !_prefs.pinned));
  }

  void toggleWebLinks() {
    _showWebLinks = !_showWebLinks;
    if (_showWebLinks) _showSettings = false;
    notifyListeners();
  }

  void toggleSettings() {
    _showSettings = !_showSettings;
    if (_showSettings) _showWebLinks = false;
    notifyListeners();
  }

  void closeOverlays() {
    if (!_showWebLinks && !_showSettings) return;
    _showWebLinks = false;
    _showSettings = false;
    notifyListeners();
  }

  void setDockPlacement(DockPlacement placement) {
    _updatePrefs(_prefs.copyWith(dockPlacement: placement));
    unawaited(
      _shell.applyLayout(
        placement: placement,
        expanded: _expanded,
        animate: true,
      ),
    );
  }

  void setAutoCollapseOnBlur(bool enabled) {
    _updatePrefs(_prefs.copyWith(autoCollapseOnBlur: enabled));
  }

  void setLocale(SidebarLocale locale) {
    _updatePrefs(_prefs.copyWith(locale: locale));
    final snap = _snapshot;
    if (snap != null) {
      _syncTraySummary(snap);
    } else {
      unawaited(_shell.updateTraySummary(null, zh: zh));
    }
  }

  /// Called when the host operating system's preferred language list changes at runtime.
  void handleSystemLocalesChanged() {
    if (_disposed || _prefs.locale != SidebarLocale.auto) return;
    notifyListeners();
    final snap = _snapshot;
    if (snap != null) {
      _syncTraySummary(snap);
    } else {
      unawaited(_shell.updateTraySummary(null, zh: zh));
    }
  }

  void setShowOfflineInstances(bool show) {
    _updatePrefs(_prefs.copyWith(showOfflineInstances: show));
  }

  void setRefreshSeconds(int seconds) {
    _updatePrefs(_prefs.copyWith(refreshSeconds: seconds.clamp(10, 300)));
    _restartPollTimer();
  }

  Future<void> switchGatewayTarget(String targetId) async {
    _updatePrefs(
      targetId == 'local'
          ? _prefs.copyWith(targetOverride: 'local')
          : _prefs.copyWith(targetOverride: targetId),
    );
    _showWebLinks = false;
    notifyListeners();
    await refresh(cacheOnlyQuota: true);
    unawaited(refresh(cacheOnlyQuota: false, silent: true));
  }

  Future<void> setActiveProvider(String providerId) async {
    final backend = _backend;
    if (backend == null) return;
    final err = await backend.setActiveProvider(
      providerId,
      targetOverride: _prefs.targetOverride,
    );
    if (err != null) {
      showToast(err);
      return;
    }
    showToast(zh ? '已切换默认实例：$providerId' : 'Default provider: $providerId');
    await refresh(cacheOnlyQuota: true, silent: true);
  }

  Future<void> openWebRoute(String? route) async {
    final backend = _backend;
    if (backend == null) return;
    _showWebLinks = false;
    notifyListeners();
    final err = await backend.openWebRoute(
      route,
      targetOverride: _prefs.targetOverride,
    );
    if (err != null) {
      showToast(err);
    } else {
      showToast(zh ? '已在浏览器打开 Web 控制台' : 'Opened Web Dashboard');
    }
  }

  Future<void> startLocalGateway() async {
    final backend = _backend;
    if (backend == null || _startingGateway) return;
    _startingGateway = true;
    notifyListeners();
    final err = await backend.startLocalGateway();
    _startingGateway = false;
    if (err != null) {
      showToast(err);
      notifyListeners();
      return;
    }
    showToast(zh ? 'Liftgate 网关已启动' : 'Liftgate gateway started');
    await refresh(cacheOnlyQuota: true);
    unawaited(refresh(cacheOnlyQuota: false, silent: true));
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
    await _backend?.dispose();
    await _shell.quit();
  }

  void _updatePrefs(SidebarPrefs next) {
    _prefs = next;
    notifyListeners();
    if (_persistPrefs) {
      _savePrefsToDisk();
    }
  }

  File _prefsFile() {
    final home = launchConfig.stateDir ??
        Platform.environment['LIFTGATE_HOME'] ??
        _defaultLiftgateHome();
    return File('$home${Platform.pathSeparator}sidebar${Platform.pathSeparator}prefs.json');
  }

  static String _defaultLiftgateHome() {
    final home = Platform.environment['HOME'] ??
        Platform.environment['USERPROFILE'] ??
        '.';
    return '$home${Platform.pathSeparator}.liftgate';
  }

  void _loadPrefsFromDisk() {
    try {
      final file = _prefsFile();
      if (!file.existsSync()) return;
      final decoded = jsonDecode(file.readAsStringSync());
      if (decoded is Map<String, dynamic>) {
        _prefs = SidebarPrefs.fromJson(decoded);
      }
    } catch (_) {}
  }

  void _savePrefsToDisk() {
    try {
      final file = _prefsFile();
      file.parent.createSync(recursive: true);
      file.writeAsStringSync(const JsonEncoder.withIndent('  ').convert(_prefs.toJson()));
    } catch (_) {}
  }

  @override
  void dispose() {
    _disposed = true;
    _pollTimer?.cancel();
    _toastTimer?.cancel();
    _shell.dispose();
    unawaited(_backend?.dispose());
    super.dispose();
  }
}
