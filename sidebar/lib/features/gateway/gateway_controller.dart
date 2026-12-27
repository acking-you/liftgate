import 'dart:async';

import 'package:flutter/foundation.dart';

import 'backend.dart';
import 'snapshot.dart';

/// A gateway is one feature. Only this object polls, pins commands to a
/// displayed origin and discards results after the user changes targets.
class GatewayController extends ChangeNotifier {
  GatewayController({
    required this.createBackend,
    required this.isChinese,
    required this.showToast,
  });
  final SidebarBackend Function() createBackend;
  final bool Function() isChinese;
  final ValueChanged<String> showToast;
  SidebarBackend? _backend;
  String? _target;
  bool _failed = false;
  bool _disposed = false;
  Timer? _pollTimer;
  int _revision = 0;
  bool? _pendingRefresh;
  Completer<void>? _inFlight;
  bool _settingProvider = false;
  SidebarSnapshot? _snapshot;
  bool _refreshingQuota = false;
  bool _startingGateway = false;
  String? _selectedInstanceId;

  bool get zh => isChinese();
  bool get settingProvider => _settingProvider;
  bool get refreshingQuota => _refreshingQuota;
  bool get startingGateway => _startingGateway;
  SidebarSnapshot? get snapshot => _snapshot;
  TranslationBackend? get translations => switch (_backend) {
    final TranslationBackend client => client,
    _ => null,
  };
  SidebarTarget? get target {
    final info = snapshot?.gateway;
    if (info == null || !info.connected) return null;
    return (selected: _target, origin: info.baseUrl);
  }

  String? get error {
    if (!_failed) return null;
    if (_backend == null) {
      return zh ? '请重新安装侧边栏组件' : 'Reinstall the sidebar bundle';
    }
    return zh ? '请检查网关配置' : 'Check your gateway settings';
  }

  SidebarInstance? get selectedInstance {
    final id = _selectedInstanceId;
    if (id == null) return null;
    return _snapshot?.instances.where((i) => i.id == id).firstOrNull;
  }

  void selectInstance(String? id) {
    if (id == _selectedInstanceId) return;
    _selectedInstanceId = id;
    notifyListeners();
  }

  Future<void> start({required String? target, required int interval}) async {
    _target = target;
    setInterval(interval);
    await refresh();
  }

  void setInterval(int seconds) {
    _pollTimer?.cancel();
    _pollTimer = Timer.periodic(Duration(seconds: seconds), (_) {
      // Loading a missing library again requires an explicit retry.
      if (_backend != null) unawaited(refresh());
    });
  }

  Future<void> switchTarget(String? target) {
    _target = target;
    _pendingRefresh = null;
    _snapshot = null;
    _selectedInstanceId = null;
    _failed = _backend == null;
    _refreshingQuota = false;
    _invalidateActions();
    notifyListeners();
    return refresh(afterChange: true);
  }

  // Background reads only use the gateway cache. Coalesce repeated clicks
  // and ticks, retaining at most one forced or post-action read.
  Future<void> refresh({bool forceQuota = false, bool afterChange = false}) {
    if (_disposed) return Future.value();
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
        final selected = _target;
        final force = _pendingRefresh!;
        _pendingRefresh = null;
        _refreshingQuota = force;
        if (force) notifyListeners();
        try {
          final client = _backend ??= createBackend();
          final next = await client.fetchSnapshot(
            refreshQuota: force,
            targetOverride: selected,
          );
          if (!_current(rev)) continue;
          final changed = _snapshot?.gateway.baseUrl != next.gateway.baseUrl;
          if (changed) _invalidateActions();
          _snapshot = next;
          _failed = false;
          if (changed || !next.gateway.connected || selectedInstance == null) {
            _selectedInstanceId = null;
          }
        } catch (_) {
          if (!_current(rev)) continue;
          _snapshot = null;
          _invalidateActions();
          _selectedInstanceId = null;
          _failed = true;
        }
        _refreshingQuota = false;
        notifyListeners();
      }
    } finally {
      _inFlight = null;
      done.complete();
    }
  }

  bool _current(int rev) => !_disposed && rev == _revision;

  // A saved profile can resolve to a new URL without a user-initiated switch.
  void _invalidateActions() {
    _revision++;
    _settingProvider = _startingGateway = false;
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
    final target = (selected: _target, origin: gateway.baseUrl);
    try {
      await run(backend, target);
      if (!_current(rev)) return;
      showToast(success);
      if (reload) await refresh(afterChange: true);
    } catch (_) {
      if (_current(rev)) {
        showToast(zh ? '操作失败，请检查网关状态' : 'Action failed. Check the gateway.');
      }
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
    notifyListeners();
    await _act(
      (backend, target) => backend.setActiveProvider(target, instance.id),
      zh
          ? '已切换默认实例为 ${instance.displayName}'
          : 'Using ${instance.displayName} by default',
    );
    if (_current(rev)) {
      _settingProvider = false;
      notifyListeners();
    }
  }

  Future<void> openWebRoute(String? route) {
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

  @override
  void dispose() {
    _disposed = true;
    _pollTimer?.cancel();
    super.dispose();
  }
}
