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
  }) : _expanded = launchConfig.startExpanded;

  final SidebarLaunchConfig launchConfig;
  final DesktopShell _shell;
  SidebarBackend? _backend;
  final bool _persistPrefs;
  final bool Function()? systemIsZhResolver;

  SidebarPrefs _prefs = const SidebarPrefs();
  int _revision = 0;
  bool? _pendingRefresh;
  Completer<void>? _inFlight;
  bool _settingProvider = false;
  SidebarSnapshot? _snapshot;
  bool _expanded;
  bool _refreshingQuota = false;
  bool _startingGateway = false;
  bool _showWebLinks = false;
  bool _showSettings = false;
  String? _selectedInstanceId;
  ActivityMode _activityMode = ActivityMode.daily;
  final Map<String, String> _selectedMeterByInstance = {};
  String? _ffiError;
  String? _toastMessage;
  Timer? _pollTimer;
  Timer? _toastTimer;
  bool _disposed = false;

  SidebarPrefs get prefs => _prefs;
  SidebarSnapshot? get snapshot => _snapshot;
  bool get expanded => _expanded;
  String? get shortcutHint => _shell.shortcutHint;
  bool get refreshingQuota => _refreshingQuota;
  bool get startingGateway => _startingGateway;
  bool get showWebLinks => _showWebLinks;
  bool get showSettings => _showSettings;
  String? get selectedInstanceId => _selectedInstanceId;
  ActivityMode get activityMode => _activityMode;
  String? get ffiError => _ffiError;
  String? get toastMessage => _toastMessage;
  bool get zh =>
      _prefs.locale.resolveIsZh(systemIsZhOverride: systemIsZhResolver?.call());

  DockPlacement get resolvedPlacement => _prefs.dockPlacement.resolvedForHost();

  SidebarInstance? get selectedInstance => _snapshot?.instances
      .where((i) => i.id == _selectedInstanceId)
      .firstOrNull;

  List<SidebarInstance> get visibleInstances {
    final items = _snapshot?.instances ?? const [];
    if (_prefs.showOfflineInstances) return items;
    return items.where((i) => i.loggedIn || i.active).toList(growable: false);
  }

  SidebarQuotaMeter? activeMeterFor(SidebarInstance inst) {
    final key = _selectedMeterByInstance[inst.id];
    return inst.allMeters.where((m) => m.uniqueKey == key).firstOrNull ??
        inst.primaryMeter ??
        inst.allMeters.firstOrNull;
  }

  Future<void> initialize() async {
    if (_persistPrefs) _loadPrefs();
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
      onRefreshQuota: () => refresh(forceQuota: true),
      onOpenWeb: openWebRoute,
      onQuit: quitApp,
    );
    if (_disposed) return;
    try {
      _backend ??= RustSidebarClient(launchConfig);
    } catch (_) {
      _ffiError = zh ? '请重新安装侧边栏组件' : 'Reinstall the sidebar bundle';
      notifyListeners();
      return;
    }
    _restartPollTimer();
    await refresh();
  }

  void _restartPollTimer() {
    _pollTimer?.cancel();
    _pollTimer = Timer.periodic(
      Duration(seconds: _prefs.refreshSeconds),
      (_) => unawaited(refresh()),
    );
  }

  // Background reads only use the gateway cache. Coalesce repeated clicks
  // and ticks, retaining at most one forced or post-action read.
  Future<void> refresh({bool forceQuota = false, bool afterChange = false}) {
    if (_disposed || _backend == null) return Future.value();
    final current = _inFlight;
    if (current != null) {
      if (afterChange || forceQuota && !_refreshingQuota) {
        _pendingRefresh = forceQuota || (_pendingRefresh ?? false);
      }
      return current.future;
    }
    _pendingRefresh = forceQuota;
    final done = _inFlight = Completer<void>();
    unawaited(_drain(done));
    return done.future;
  }

  Future<void> _drain(Completer<void> done) async {
    try {
      while (!_disposed && _pendingRefresh != null) {
        final rev = _revision;
        final selected = _prefs.targetOverride;
        final force = _pendingRefresh!;
        _pendingRefresh = null;
        _refreshingQuota = force;
        if (force) notifyListeners();
        try {
          final next = await _backend!.fetchSnapshot(
            refreshQuota: force,
            targetOverride: selected,
          );
          if (!_current(rev)) continue;
          final originChanged =
              _snapshot?.gateway.baseUrl != next.gateway.baseUrl;
          _snapshot = next;
          _ffiError = null;
          if (originChanged || !next.gateway.connected) {
            _selectedMeterByInstance.clear();
            _selectedInstanceId = null;
          } else if (selectedInstance == null) {
            _selectedInstanceId = null;
          }
        } catch (_) {
          if (!_current(rev)) continue;
          _snapshot = null;
          _ffiError = zh ? '请检查网关配置' : 'Check your gateway settings';
        }
        _refreshingQuota = false;
        _syncTraySummary();
        notifyListeners();
      }
    } finally {
      _inFlight = null;
      done.complete();
    }
  }

  bool _current(int rev) => !_disposed && rev == _revision;

  void _syncTraySummary() {
    final snap = _snapshot;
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
      _showWebLinks = false;
      _showSettings = false;
    }
    notifyListeners();
    unawaited(
      _shell.applyLayout(placement: _prefs.dockPlacement, expanded: _expanded),
    );
    if (_expanded) {
      unawaited(refresh());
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
    unawaited(_shell.applyLayout(placement: placement, expanded: _expanded));
  }

  void setAutoCollapseOnBlur(bool enabled) {
    _updatePrefs(_prefs.copyWith(autoCollapseOnBlur: enabled));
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
    _restartPollTimer();
  }

  Future<void> switchGatewayTarget(String? targetId) {
    _revision++;
    _pendingRefresh = null;
    _snapshot = null;
    _ffiError = null;
    _refreshingQuota = _settingProvider = _startingGateway = false;
    _selectedInstanceId = null;
    _selectedMeterByInstance.clear();
    _showWebLinks = false;
    _toastTimer?.cancel();
    _toastMessage = null;
    _updatePrefs(
      _prefs.copyWith(
        targetOverride: targetId,
        clearTargetOverride: targetId == null,
      ),
    );
    _syncTraySummary();
    return refresh(afterChange: true);
  }

  // Pin each action to the origin the user was actually looking at.
  Future<void> _act(
    Future<void> Function(SidebarBackend, SidebarTarget) run,
    String success, {
    bool reload = true,
  }) async {
    final gateway = _snapshot?.gateway;
    final backend = _backend;
    if (_disposed || gateway == null || backend == null) return;
    final rev = _revision;
    final target = (selected: _prefs.targetOverride, origin: gateway.baseUrl);
    try {
      await run(backend, target);
      if (!_current(rev)) return;
      showToast(success);
      if (reload) await refresh(afterChange: true);
    } catch (err) {
      if (_current(rev)) showToast(err.toString());
    }
  }

  Future<void> setActiveProvider(SidebarInstance instance) async {
    if (_settingProvider ||
        _snapshot?.gateway.connected != true ||
        !instance.loggedIn ||
        !identical(instance, selectedInstance)) {
      return;
    }
    final rev = _revision;
    _settingProvider = true;
    await _act(
      (backend, target) => backend.setActiveProvider(target, instance.id),
      zh
          ? '已切换默认实例为 ${instance.displayName}'
          : 'Using ${instance.displayName} by default',
    );
    if (_current(rev)) _settingProvider = false;
  }

  Future<void> openWebRoute(String? route) {
    closeOverlays();
    return _act(
      (backend, target) => backend.openWebRoute(target, route),
      zh ? '已在浏览器打开 Web 控制台' : 'Opened Web Dashboard',
      reload: false,
    );
  }

  Future<void> startLocalGateway() async {
    if (_startingGateway || _snapshot?.gateway.canStart != true) return;
    final rev = _revision;
    _startingGateway = true;
    notifyListeners();
    await _act(
      (backend, target) => backend.startLocalGateway(target),
      zh ? 'Liftgate 网关已启动' : 'Liftgate gateway started',
    );
    if (!_current(rev)) return;
    _startingGateway = false;
    notifyListeners();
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

  Future<void> quitApp() => _shell.quit();

  File get _prefsFile =>
      File('${launchConfig.sidebarDirectory.path}/prefs.json');

  JsonMap _readPrefs(File file) {
    if (!file.existsSync()) return {};
    if (file.lengthSync() > 65536) throw const FormatException();
    return jsonDecode(file.readAsStringSync()) as JsonMap;
  }

  void _loadPrefs() {
    try {
      _prefs = SidebarPrefs.fromJson(_readPrefs(_prefsFile));
    } catch (_) {
      // Keep incompatible files untouched. Editing will report the error.
    }
  }

  void _updatePrefs(SidebarPrefs next) {
    final previous = _prefs.toJson();
    _prefs = next;
    notifyListeners();
    if (!_persistPrefs) return;
    try {
      final file = _prefsFile;
      file.parent.createSync(recursive: true);
      // An explicit --listen or --remote can have its own window. Merge
      // only the preferences edited here into the latest shared file.
      final lock = File('${file.path}.lock').openSync(mode: FileMode.append);
      try {
        lock.lockSync(FileLock.exclusive);
        final saved = _readPrefs(file);
        SidebarPrefs.fromJson(saved);
        final updated = next.toJson();
        for (final key in {...previous.keys, ...updated.keys}) {
          if (previous[key] == updated[key]) continue;
          if (key == 'locale') saved.remove('locale_zh');
          if (updated.containsKey(key)) {
            saved[key] = updated[key];
          } else {
            saved.remove(key);
          }
        }
        final tmp = File('${file.path}.$pid.tmp')..createSync(exclusive: true);
        try {
          tmp.writeAsStringSync(jsonEncode(saved), flush: true);
          tmp.renameSync(file.path);
        } finally {
          if (tmp.existsSync()) tmp.deleteSync();
        }
      } finally {
        lock.closeSync();
      }
    } catch (_) {
      showToast(zh ? '无法保存设置' : 'Could not save preferences');
    }
  }

  @override
  void dispose() {
    _disposed = true;
    _pollTimer?.cancel();
    _toastTimer?.cancel();
    _shell.dispose();
    super.dispose();
  }
}
