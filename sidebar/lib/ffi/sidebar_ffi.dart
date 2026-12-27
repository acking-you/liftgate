import 'dart:convert';
import 'dart:ffi' as ffi;
import 'dart:io';
import 'dart:isolate';

import 'package:ffi/ffi.dart';
import 'package:flutter/foundation.dart' show kReleaseMode;

import '../models/sidebar_models.dart';

typedef _Request = ffi.Pointer<Utf8> Function(ffi.Pointer<Utf8>);
typedef _Free = ffi.Void Function(ffi.Pointer<Utf8>);

/// Actions carry both the selected profile and the origin shown on screen.
typedef SidebarTarget = ({String? selected, String origin});

abstract interface class SidebarBackend {
  Future<SidebarSnapshot> fetchSnapshot({
    required bool refreshQuota,
    required bool cacheOnlyQuota,
    String? targetOverride,
  });

  Future<void> setActiveProvider(SidebarTarget target, String providerId);
  Future<void> openWebRoute(SidebarTarget target, String? route);
  Future<void> startLocalGateway(SidebarTarget target);
}

/// Keep the bundled code mapped for the life of the app. Only immutable input
/// and symbol addresses cross the isolate boundary. The Rust runtime is shared.
class RustSidebarClient implements SidebarBackend {
  RustSidebarClient(SidebarLaunchConfig config)
    : _config = config.toRustConfigJson(),
      _bridge = _Bridge.load();

  final Map<String, dynamic> _config;
  final _Bridge _bridge;

  @override
  Future<SidebarSnapshot> fetchSnapshot({
    required bool refreshQuota,
    required bool cacheOnlyQuota,
    String? targetOverride,
  }) {
    final bridge = _bridge;
    final input = _input({
      'snapshot': {
        'refresh_quota': refreshQuota,
        'cache_only_quota': cacheOnlyQuota,
        'tz_offset_mins': DateTime.now().timeZoneOffset.inMinutes,
        'target_override': ?targetOverride,
      },
    });
    return Isolate.run(() => SidebarSnapshot.fromJson(bridge.invoke(input)));
  }

  String _input(Object action) =>
      jsonEncode({'config': _config, 'action': action});

  Future<void> _command(SidebarTarget target, Object command) {
    final bridge = _bridge;
    final input = _input({
      'gateway': {
        'target_override': ?target.selected,
        'expected_base_url': target.origin,
        'command': command,
      },
    });
    // A slow quota read should not hold up a click on a Web link.
    return Isolate.run(() {
      if (bridge.invoke(input)['ok'] != true) {
        throw StateError('No confirmation from Liftgate');
      }
    });
  }

  @override
  Future<void> setActiveProvider(SidebarTarget target, String providerId) =>
      _command(target, {'set_active_provider': providerId});

  @override
  Future<void> openWebRoute(SidebarTarget target, String? route) =>
      _command(target, {'open_web': route});

  @override
  Future<void> startLocalGateway(SidebarTarget target) =>
      _command(target, 'start_gateway');
}

class _Bridge {
  const _Bridge(this.requestAddress, this.freeAddress);
  final int requestAddress;
  final int freeAddress;

  factory _Bridge.load() {
    final lib = ffi.DynamicLibrary.open(_libraryPath());
    return _Bridge(
      lib
          .lookup<ffi.NativeFunction<_Request>>('liftgate_sidebar_request_v1')
          .address,
      lib
          .lookup<ffi.NativeFunction<_Free>>('liftgate_sidebar_free_string')
          .address,
    );
  }

  Map<String, dynamic> invoke(String json) {
    final request = ffi.Pointer<ffi.NativeFunction<_Request>>.fromAddress(
      requestAddress,
    ).asFunction<_Request>();
    final release = ffi.Pointer<ffi.NativeFunction<_Free>>.fromAddress(
      freeAddress,
    ).asFunction<void Function(ffi.Pointer<Utf8>)>();
    final input = json.toNativeUtf8();
    try {
      final result = request(input);
      if (result == ffi.nullptr) throw StateError('Sidebar bridge failed');
      try {
        final data = jsonDecode(result.toDartString()) as Map<String, dynamic>;
        if (data['error'] case final String error) throw StateError(error);
        return data;
      } finally {
        release(result);
      }
    } finally {
      malloc.free(input);
    }
  }

  static String _libraryPath() {
    final exe = File(Platform.resolvedExecutable).parent;
    final name = Platform.isWindows
        ? 'liftgate_sidebar_ffi.dll'
        : Platform.isMacOS
        ? 'libliftgate_sidebar_ffi.dylib'
        : 'libliftgate_sidebar_ffi.so';
    final directory = Platform.isMacOS
        ? exe.parent.uri.resolve('Frameworks/')
        : Platform.isLinux
        ? exe.uri.resolve('lib/')
        : exe.uri;
    // Release builds should never search a caller's working directory for code.
    if (!kReleaseMode) {
      final override = Platform.environment['LIFTGATE_SIDEBAR_FFI_LIB'];
      if (override != null && override.isNotEmpty) {
        return File(override).absolute.path;
      }
      final root = Platform.environment['CARGO_TARGET_DIR'] ?? '../target';
      final debug = File('$root/debug/$name');
      if (debug.existsSync()) return debug.absolute.path;
    }
    return File.fromUri(directory.resolve(name)).path;
  }
}
