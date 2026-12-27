import 'dart:async';
import 'dart:convert';
import 'dart:ffi' as ffi;
import 'dart:io';
import 'dart:isolate';

import 'package:ffi/ffi.dart';

import '../models/sidebar_models.dart';

typedef _CreateNative = ffi.Pointer<ffi.Void> Function(ffi.Pointer<Utf8>);
typedef _CreateDart = ffi.Pointer<ffi.Void> Function(ffi.Pointer<Utf8>);

typedef _DestroyNative = ffi.Void Function(ffi.Pointer<ffi.Void>);
typedef _DestroyDart = void Function(ffi.Pointer<ffi.Void>);

typedef _CallWithJsonNative = ffi.Pointer<Utf8> Function(
  ffi.Pointer<ffi.Void>,
  ffi.Pointer<Utf8>,
);
typedef _CallWithJsonDart = ffi.Pointer<Utf8> Function(
  ffi.Pointer<ffi.Void>,
  ffi.Pointer<Utf8>,
);

typedef _CallUnaryNative = ffi.Pointer<Utf8> Function(ffi.Pointer<ffi.Void>);
typedef _CallUnaryDart = ffi.Pointer<Utf8> Function(ffi.Pointer<ffi.Void>);

typedef _FreeStringNative = ffi.Void Function(ffi.Pointer<Utf8>);
typedef _FreeStringDart = void Function(ffi.Pointer<Utf8>);

abstract interface class SidebarBackend {
  Future<SidebarSnapshot> fetchSnapshot({
    required bool refreshQuota,
    required bool cacheOnlyQuota,
    String? targetOverride,
  });

  Future<String?> setActiveProvider(
    String providerId, {
    String? targetOverride,
  });

  Future<String?> openWebRoute(
    String? route, {
    String? targetOverride,
    bool launchBrowser = true,
  });

  Future<String?> startLocalGateway();

  Future<void> dispose();
}

/// Persistent worker-isolate client over `libliftgate_sidebar_ffi` so Rust's Tokio runtime stays
/// warm and Flutter's UI thread never stalls during network or quota probes.
class RustSidebarClient implements SidebarBackend {
  RustSidebarClient._(this._config);

  final SidebarLaunchConfig _config;
  Isolate? _isolate;
  SendPort? _workerPort;
  ReceivePort? _responses;
  final Map<int, Completer<Map<String, dynamic>>> _pending = {};
  int _nextId = 1;
  bool _disposed = false;

  static Future<RustSidebarClient> open(SidebarLaunchConfig config) async {
    final client = RustSidebarClient._(config);
    await client._startWorker();
    return client;
  }

  Future<void> _startWorker() async {
    final libPath = resolveSidebarFfiLibraryPath();
    final ready = ReceivePort();
    _responses = ReceivePort();
    _responses!.listen((dynamic message) {
      if (message is Map<String, dynamic>) {
        final id = message['id'] as int?;
        if (id != null) {
          final completer = _pending.remove(id);
          completer?.complete(message);
        }
      }
    });

    _isolate = await Isolate.spawn(
      _workerEntrypoint,
      <String, dynamic>{
        'ready': ready.sendPort,
        'reply': _responses!.sendPort,
        'lib_path': libPath,
        'config_json': jsonEncode(_config.toRustConfigJson()),
      },
      debugName: 'liftgate-sidebar-rust-worker',
    );

    final init = await ready.first;
    ready.close();
    if (init is SendPort) {
      _workerPort = init;
      return;
    }
    throw StateError(init?.toString() ?? 'Failed to start Rust sidebar FFI worker');
  }

  Future<Map<String, dynamic>> _call(String op, [Map<String, dynamic>? payload]) {
    if (_disposed || _workerPort == null) {
      throw StateError('RustSidebarClient is closed');
    }
    final id = _nextId++;
    final completer = Completer<Map<String, dynamic>>();
    _pending[id] = completer;
    _workerPort!.send(<String, dynamic>{
      'id': id,
      'op': op,
      'payload': ?payload,
    });
    return completer.future;
  }

  @override
  Future<SidebarSnapshot> fetchSnapshot({
    required bool refreshQuota,
    required bool cacheOnlyQuota,
    String? targetOverride,
  }) async {
    final tzOffsetMins = DateTime.now().timeZoneOffset.inMinutes;
    final res = await _call('fetch_snapshot', <String, dynamic>{
      'refresh_quota': refreshQuota,
      'cache_only_quota': cacheOnlyQuota,
      'tz_offset_mins': tzOffsetMins,
      if (targetOverride != null && targetOverride.isNotEmpty)
        'target_override': targetOverride,
    });
    final raw = res['json'] as String? ?? '{}';
    final decoded = jsonDecode(raw) as Map<String, dynamic>;
    if (decoded['gateway'] == null && decoded['error'] != null) {
      throw StateError(decoded['error'].toString());
    }
    return SidebarSnapshot.fromJson(decoded);
  }

  @override
  Future<String?> setActiveProvider(
    String providerId, {
    String? targetOverride,
  }) async {
    final res = await _call('set_active_provider', <String, dynamic>{
      'provider_id': providerId,
      if (targetOverride != null && targetOverride.isNotEmpty)
        'target_override': targetOverride,
    });
    final decoded = jsonDecode(res['json'] as String? ?? '{}') as Map<String, dynamic>;
    if (decoded['ok'] == true) return null;
    return decoded['error']?.toString() ?? 'Failed to switch provider';
  }

  @override
  Future<String?> openWebRoute(
    String? route, {
    String? targetOverride,
    bool launchBrowser = true,
  }) async {
    final res = await _call('open_web', <String, dynamic>{
      'route': ?route,
      if (targetOverride != null && targetOverride.isNotEmpty)
        'target_override': targetOverride,
      'launch_browser': launchBrowser,
    });
    final decoded = jsonDecode(res['json'] as String? ?? '{}') as Map<String, dynamic>;
    if (decoded['ok'] == true) return null;
    return decoded['error']?.toString() ?? 'Failed to open Web dashboard';
  }

  @override
  Future<String?> startLocalGateway() async {
    final res = await _call('start_gateway');
    final decoded = jsonDecode(res['json'] as String? ?? '{}') as Map<String, dynamic>;
    if (decoded['ok'] == true) return null;
    return decoded['error']?.toString() ?? 'Failed to start gateway';
  }

  @override
  Future<void> dispose() async {
    if (_disposed) return;
    _disposed = true;
    _workerPort?.send(const <String, dynamic>{'op': 'shutdown'});
    for (final pending in _pending.values) {
      if (!pending.isCompleted) {
        pending.completeError(StateError('RustSidebarClient disposed'));
      }
    }
    _pending.clear();
    _responses?.close();
    _isolate?.kill(priority: Isolate.beforeNextEvent);
    _isolate = null;
    _workerPort = null;
  }
}

void _workerEntrypoint(Map<String, dynamic> init) {
  final readyPort = init['ready'] as SendPort;
  final replyPort = init['reply'] as SendPort;
  final libPath = init['lib_path'] as String?;
  final configJson = init['config_json'] as String;

  ffi.DynamicLibrary dylib;
  try {
    dylib = libPath != null
        ? ffi.DynamicLibrary.open(libPath)
        : ffi.DynamicLibrary.open(_defaultLibraryName());
  } catch (err) {
    readyPort.send('Unable to load ${_defaultLibraryName()}: $err');
    return;
  }

  final create = dylib.lookupFunction<_CreateNative, _CreateDart>('liftgate_sidebar_create');
  final destroy = dylib.lookupFunction<_DestroyNative, _DestroyDart>('liftgate_sidebar_destroy');
  final fetchSnap = dylib.lookupFunction<_CallWithJsonNative, _CallWithJsonDart>(
    'liftgate_sidebar_fetch_snapshot',
  );
  final setActive = dylib.lookupFunction<_CallWithJsonNative, _CallWithJsonDart>(
    'liftgate_sidebar_set_active_provider',
  );
  final openWeb = dylib.lookupFunction<_CallWithJsonNative, _CallWithJsonDart>(
    'liftgate_sidebar_open_web',
  );
  final startGw = dylib.lookupFunction<_CallUnaryNative, _CallUnaryDart>(
    'liftgate_sidebar_start_gateway',
  );
  final freeStr = dylib.lookupFunction<_FreeStringNative, _FreeStringDart>(
    'liftgate_sidebar_free_string',
  );

  final cfgPtr = configJson.toNativeUtf8();
  final handle = create(cfgPtr);
  malloc.free(cfgPtr);
  if (handle == ffi.nullptr) {
    readyPort.send('liftgate_sidebar_create returned null handle');
    return;
  }

  final commands = ReceivePort();
  readyPort.send(commands.sendPort);

  String consumeCString(ffi.Pointer<Utf8> ptr) {
    if (ptr == ffi.nullptr) return '{"error":"null FFI reply"}';
    try {
      return ptr.toDartString();
    } finally {
      freeStr(ptr);
    }
  }

  commands.listen((dynamic raw) {
    if (raw is! Map<String, dynamic>) return;
    final op = raw['op'] as String?;
    if (op == 'shutdown') {
      commands.close();
      destroy(handle);
      return;
    }
    final id = raw['id'] as int?;
    final payload = raw['payload'] as Map<String, dynamic>?;
    String jsonResult;
    if (op == 'fetch_snapshot') {
      final ptr = jsonEncode(payload ?? const {}).toNativeUtf8();
      try {
        jsonResult = consumeCString(fetchSnap(handle, ptr));
      } finally {
        malloc.free(ptr);
      }
    } else if (op == 'set_active_provider') {
      final ptr = jsonEncode(payload ?? const {}).toNativeUtf8();
      try {
        jsonResult = consumeCString(setActive(handle, ptr));
      } finally {
        malloc.free(ptr);
      }
    } else if (op == 'open_web') {
      final ptr = jsonEncode(payload ?? const {}).toNativeUtf8();
      try {
        jsonResult = consumeCString(openWeb(handle, ptr));
      } finally {
        malloc.free(ptr);
      }
    } else if (op == 'start_gateway') {
      jsonResult = consumeCString(startGw(handle));
    } else {
      jsonResult = '{"ok":false,"error":"unknown FFI operation"}';
    }
    replyPort.send(<String, dynamic>{'id': id, 'json': jsonResult});
  });
}

String _defaultLibraryName() {
  if (Platform.isMacOS) return 'libliftgate_sidebar_ffi.dylib';
  if (Platform.isWindows) return 'liftgate_sidebar_ffi.dll';
  return 'libliftgate_sidebar_ffi.so';
}

/// Locates the bundled or workspace-built `liftgate_sidebar_ffi` dynamic library across macOS,
/// Windows, and Linux.
String? resolveSidebarFfiLibraryPath() {
  final envOverride = Platform.environment['LIFTGATE_SIDEBAR_FFI_LIB']?.trim();
  if (envOverride != null && envOverride.isNotEmpty && File(envOverride).existsSync()) {
    return envOverride;
  }

  final libName = _defaultLibraryName();
  final exeDir = File(Platform.resolvedExecutable).parent.path;
  final sep = Platform.pathSeparator;
  final candidates = <String>[
    if (Platform.isMacOS) '$exeDir$sep..${sep}Frameworks$sep$libName',
    if (Platform.isLinux) '$exeDir${sep}lib$sep$libName',
    '$exeDir$sep$libName',
  ];

  final cwd = Directory.current.path;
  final cargoTargetDir = Platform.environment['CARGO_TARGET_DIR']?.trim();
  if (cargoTargetDir != null && cargoTargetDir.isNotEmpty) {
    candidates.addAll(<String>[
      '$cargoTargetDir${sep}release$sep$libName',
      '$cargoTargetDir${sep}debug$sep$libName',
    ]);
  }
  for (final root in <String>[cwd, '$cwd$sep..']) {
    candidates.addAll(<String>[
      '$root${sep}target${sep}release$sep$libName',
      '$root${sep}target${sep}debug$sep$libName',
    ]);
  }

  for (final path in candidates) {
    if (File(path).existsSync()) {
      return File(path).absolute.path;
    }
  }
  return null;
}
