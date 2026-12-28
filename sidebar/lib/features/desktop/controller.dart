import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:nativeapi/nativeapi.dart' as na;

import '../../config/preferences_store.dart';
import '../../config/sidebar_config.dart';
import '../../platform/gateway_ffi.dart';
import '../gateway/snapshot.dart';

typedef MapView = Map<String, dynamic>;
typedef Action = Future<void> Function(Object command);

List<MapView> rows(dynamic items) =>
    (items as List? ?? const []).cast<MapView>();
bool finished(MapView task) =>
    const ['done', 'failed', 'canceled'].contains(task['state']);
String bytes(num value) {
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  var i = 0;
  while (value >= 1024 && i < 4) {
    value /= 1024;
    i++;
  }
  return '${value.toStringAsFixed(i == 0 ? 0 : 1)} ${units[i]}';
}

String shortId(String id) => id.length <= 6 ? id : id.substring(id.length - 6);

class DesktopController extends ChangeNotifier {
  DesktopController(
    this.prefs,
    this.zh,
    this.notice,
    this.config,
    this.collapse,
  );
  final VoidCallback collapse;
  final SidebarLaunchConfig config;
  final PreferencesStore? prefs;
  final bool Function() zh;
  final ValueChanged<String> notice;
  JsonMap _state = {};
  int get seq => _state['seq'] ?? -1;
  bool get owner => _state['owner'] == true;
  bool get preparing => _state['preparing'] == true;
  bool get recovery => _state['recovery'] == true;
  bool get paused => _state['paused'] == true;

  // Calls run in separate FFI isolates. Preserve the OS event order even
  // if the user unlocks before the clipboard watcher has stopped.
  Future<bool> Function()? sessionActive;
  Future<void> _session = Future.value();
  int _sessionEpoch = 0;

  Future<void> claim() async {
    await run('claim');
    if (owner) await session(false);
  }

  Future<void> session(bool locked) {
    final epoch = ++_sessionEpoch;
    if (!owner) return Future.value();
    return _session = _session.then((_) async {
      if (locked) {
        await run('suspend');
      } else if (!_closed &&
          await sessionActive?.call() == true &&
          epoch == _sessionEpoch) {
        await run('unlock');
      }
    });
  }

  bool get awake => _state['awake'] == true;
  List<MapView> get draft => rows(_state['draft']);
  MapView? get input => _state['input'];
  bool get sharing => (link?['sharing'] as List?)?.isNotEmpty == true;
  MapView? get link => _state['link'];
  MapView? get status => link?['status'];
  MapView? get pair => status?['pairing'];
  bool get confirming => pair?['needsAccept'] == true;
  List<MapView> get peers => rows(status?['peers']);
  List<MapView> get trusted => peers.where((p) => p['paired'] == true).toList();
  List<MapView> get transfers => rows(status?['transfers']).reversed.toList();
  MapView? get active => transfers.where((t) => !finished(t)).firstOrNull;
  bool canRetry(String id) => _state['retry']?.contains(id) == true;
  MapView? get selected =>
      trusted.where((p) => p['id'] == selectedId).firstOrNull;
  bool get supportsInput => Platform.isMacOS;
  bool get inputEnabled => input?['settings']?['enabled'] == true;

  // The bridge saves a whole Settings value. Rebase each edit on the last
  // acknowledged settings so rapid changes to different controls compose.
  Future<void> _inputWrites = Future.value();
  Future<void> _writeInput(Object? Function() command) {
    final epoch = _sessionEpoch;
    return _inputWrites = _inputWrites.then((_) async {
      if (_closed || epoch != _sessionEpoch || !owner || paused) return;
      final next = command();
      if (next != null) await run(next);
    });
  }

  Future<void> inputAction(String action, [String? id]) => _writeInput(
    () => {
      'input': {'action': action, 'id': id},
    },
  );

  Future<void> inputPreset(String target, String preset) => _writeInput(
    () => {
      'input_preset': {'target': target, 'preset': preset},
    },
  );

  Future<void> editInput(void Function(MapView settings) edit) =>
      _writeInput(() {
        final settings = input?['settings'];
        if (settings == null) return null;
        final next = jsonDecode(jsonEncode(settings)) as MapView;
        edit(next);
        return {'apply': next};
      });

  bool get connectable => Platform.isMacOS || Platform.isWindows;
  bool _closed = false, _watching = false, _sending = false;
  bool get sending => _sending;
  bool picking = false, hover = false, grid = false, wide = false;
  String? selectedId, error;
  bool _chose = false;
  String? _lastEvent;
  static const platform = MethodChannel('liftgate/sidebar/actions');
  Future<void> openPermission({required bool screen}) async {
    try {
      final opened = await platform.invokeMethod<bool>(
        screen ? 'screenRecording' : 'accessibility',
        zh(),
      );
      if (_closed) return;
      if (opened == true) {
        // Leave the drop destination clear without losing the current page.
        collapse();
        return;
      }
    } on PlatformException {
      // Keep the panel open if System Settings could not be launched.
    }
    if (!_closed) notice(zh() ? '无法打开系统设置' : 'Could not open System Settings');
  }

  List<String> get excluded => switch (prefs?.read('excluded_apps')) {
    List items => items.whereType<String>().toList(),
    _ => const [],
  };
  Future<void> exclude(String list) async {
    final apps = list
        .split(RegExp('[,，]'))
        .map((v) => v.trim())
        .where((v) => v.isNotEmpty)
        .toSet()
        .toList();
    if (link != null) {
      await run('pause_sharing');
      if (error != null) return;
    }
    if (_closed) return;
    try {
      if (prefs == null || list.length > 2048) throw const FormatException();
      prefs!.update((p) => p['excluded_apps'] = apps);
      notice(
        zh()
            ? '已保存。剪贴板同步需重新开启'
            : 'Saved. Re-enable clipboard sharing if needed.',
      );
    } catch (_) {
      error = 'write';
    }
    notifyListeners();
  }

  bool get muted => prefs?.read('mute_files') == true;
  String get summary {
    if (hover) return zh() ? '松开以添加' : 'Drop here';
    if (confirming) return zh() ? '确认配对' : 'Pairing';
    if (preparing) return zh() ? '正在准备' : 'Preparing';
    if (active case final t?) {
      final total = t['totalBytes'] as int;
      return total > 0
          ? '${(100 * t["doneBytes"] / total).floor()}%'
          : (zh() ? '传输中' : 'Transfer');
    }
    return '';
  }

  bool dragging = false;
  bool get showDrop => dragging || hover;

  void choose(String? id) {
    _chose = true;
    selectedId = id;
    notifyListeners();
  }

  void toggleGrid() {
    grid = !grid;
    notifyListeners();
  }

  void toggleWide() {
    wide = !wide;
    notifyListeners();
  }

  void mute(bool value) {
    try {
      prefs?.update((p) => p['mute_files'] = value);
    } catch (_) {
      error = 'write';
    }
    notifyListeners();
  }

  Future<MapView?> call(Object command) async {
    try {
      final data =
          command == 'about' ||
              command == 'check' ||
              command is Map && command.containsKey('login')
          ? await maintenance(config, command)
          : await desktopRequest(command);
      if (_closed) return null;
      if (data['failure'] != null) {
        error = data['failure'];
        notifyListeners();
      }
      return data;
    } catch (_) {
      if (!_closed) {
        error = 'unsupported';
        notifyListeners();
      }
      return null;
    }
  }

  Future<void> run(Object command) async {
    if (_closed) return;
    error = null;
    final data = await call(command);
    if (data != null) _accept(data);
  }

  void _accept(MapView data) {
    if (_closed || data['seq'] == null || data['seq'] < seq) return;
    final old = transfers;
    _state = data;
    if (selected == null) {
      if (selectedId != null) _chose = true;
      selectedId = (!_chose && trusted.length == 1)
          ? trusted.single['id']
          : null;
    }
    final clip = status?['clipboard']?['last'];
    final event = clip?['serial']?.toString();
    final received = event != _lastEvent && clip?['direction'] == 'receive';
    // Advance even when muted. Serials restart with each Link service.
    _lastEvent = event;
    if (!muted) {
      for (final task in transfers.where(finished)) {
        if (!old.any((t) => t['id'] == task['id'] && finished(t))) {
          notice(
            task['state'] == 'done'
                ? (zh() ? '文件传输完成' : 'Transfer completed')
                : (zh() ? '传输已停止，查看记录' : 'Transfer stopped. Check history.'),
          );
          break;
        }
      }
      if (received) {
        notice(zh() ? '已收到一段文字' : 'Text received');
      }
    }
    notifyListeners();
    if (!_watching && (link != null || input != null)) unawaited(_watch());
  }

  Future<void> _watch() async {
    _watching = true;
    try {
      while (!_closed && (link != null || input != null)) {
        final data = await call({'wait': seq});
        if (data == null || data['seq'] == null) break;
        _accept(data);
      }
    } finally {
      _watching = false;
    }
  }

  Future<void> send() async {
    if (_sending || preparing || draft.isEmpty || selected?['online'] != true) {
      return;
    }
    _sending = true;
    notifyListeners();
    try {
      await run({
        'send': {'peer': selectedId, 'revision': _state['revision']},
      });
    } finally {
      _sending = false;
      if (!_closed) notifyListeners();
    }
  }

  Future<List<String>> pick(na.FileDialogMode mode) async {
    if (picking || _closed) return [];
    picking = true;
    try {
      final dialog = na.FileDialog.create(mode);
      if (dialog == null) {
        error = 'unsupported';
        return [];
      }
      try {
        if (!dialog.open()) return [];
        return dialog.paths;
      } finally {
        dialog.dispose();
      }
    } catch (_) {
      error = 'source';
      return [];
    } finally {
      picking = false;
      if (!_closed) notifyListeners();
    }
  }

  Future<void> add({bool folder = false}) async {
    final paths = await pick(
      folder ? na.FileDialogMode.selectFolders : na.FileDialogMode.openFiles,
    );
    if (paths.isNotEmpty) await run({'add': paths});
  }

  Future<void> receiveInto() async {
    final dirs = await pick(na.FileDialogMode.selectFolder);
    if (dirs.isNotEmpty) await run({'folder': dirs.first});
  }

  Future<bool> save(String text) async {
    final files = await pick(na.FileDialogMode.saveFile);
    if (files.isEmpty) return false;
    final reply = await call({
      'save': {'path': files.first, 'text': text},
    });
    return reply?['ok'] == true;
  }

  void dismiss() {
    error = null;
    notifyListeners();
  }

  @override
  void dispose() {
    _closed = true;
    super.dispose();
  }
}
