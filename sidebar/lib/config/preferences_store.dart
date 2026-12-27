import 'dart:convert';
import 'dart:io';

import 'sidebar_config.dart';

/// Multiple desktop windows can share preferences. Commit only the keys
/// touched by this window, preserving other features and launch overrides.
class PreferencesStore {
  PreferencesStore(Directory directory)
    : file = File('${directory.path}/prefs.json');
  final File file;

  Map<String, dynamic> _read() {
    if (!file.existsSync()) return {};
    if (file.lengthSync() > 65536) throw const FormatException();
    final decoded = jsonDecode(file.readAsStringSync());
    if (decoded is! Map<String, dynamic>) throw const FormatException();
    return decoded;
  }

  SidebarPrefs load() {
    try {
      return SidebarPrefs.fromJson(_read());
    } catch (_) {
      // Never replace an invalid or incompatible file with defaults.
      return const SidebarPrefs();
    }
  }

  void save(SidebarPrefs before, SidebarPrefs after) {
    final previous = before.toJson();
    final updated = after.toJson();
    update((saved) {
      for (final key in {...previous.keys, ...updated.keys}) {
        if (previous[key] == updated[key]) continue;
        if (key == 'locale') saved.remove('locale_zh');
        if (updated.containsKey(key)) {
          saved[key] = updated[key];
        } else {
          saved.remove(key);
        }
      }
    });
  }

  Object? read(String key) {
    try {
      return _read()[key];
    } catch (_) {
      return null;
    }
  }

  void update(void Function(Map<String, dynamic>) apply) {
    file.parent.createSync(recursive: true);
    final lock = File('${file.path}.lock').openSync(mode: FileMode.append);
    try {
      lock.lockSync(FileLock.exclusive);
      final saved = _read();
      SidebarPrefs.fromJson(saved);
      apply(saved);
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
  }
}
