import 'dart:io';

import 'package:flutter/services.dart';
import 'package:nativeapi/nativeapi.dart' as na;

import '../config/preferences_store.dart';

/// Opening the editor never implies consent to read another app's selection.
class TranslationShortcut {
  static const standard = 'Ctrl+Grave';
  static final _valid = RegExp(
    r'^(?:(?:Ctrl|Alt|Shift|Cmd|Super)\+)+(?:Grave|[A-Z0-9]|F(?:[1-9]|1[0-2]))$',
  );
  na.Shortcut? _registered;
  String accelerator = standard;
  bool get active => _registered != null;
  bool get enabled => accelerator.isNotEmpty;
  String get label => accelerator
      .replaceAll('Grave', '`')
      .replaceAll('Super', 'Win')
      .replaceAll('Cmd', '⌘');

  void load(PreferencesStore? prefs) {
    final saved = prefs?.read('translation_shortcut');
    if (saved is String && (saved.isEmpty || _valid.hasMatch(saved))) {
      accelerator = saved;
      return;
    }
    // Preserve an explicitly configured shortcut from 0.2.x.
    final key = prefs?.read('selection_key');
    if (prefs?.read('selection_enabled') == true &&
        key is String &&
        key != 'L' &&
        RegExp(r'^[A-Z]$').hasMatch(key)) {
      accelerator = '${Platform.isMacOS ? "Cmd" : "Ctrl"}+Shift+$key';
    }
  }

  static String? record(KeyDownEvent event) {
    final kb = HardwareKeyboard.instance;
    if (!kb.isControlPressed && !kb.isAltPressed && !kb.isMetaPressed) {
      return null;
    }
    final key = event.logicalKey;
    final token = event.physicalKey == PhysicalKeyboardKey.backquote
        ? 'Grave'
        : key.keyLabel.toUpperCase();
    final value = [
      if (kb.isControlPressed) 'Ctrl',
      if (kb.isMetaPressed) Platform.isMacOS ? 'Cmd' : 'Super',
      if (kb.isAltPressed) 'Alt',
      if (kb.isShiftPressed) 'Shift',
      token,
    ].join('+');
    return _valid.hasMatch(value) ? value : null;
  }

  // Claim the replacement before releasing a working shortcut. A conflict
  // or a failed preferences write must not leave the user without a binding.
  bool bind(String next, VoidCallback open, {PreferencesStore? save}) {
    if (next == accelerator && active) return true;
    na.Shortcut? candidate;
    if (next.isNotEmpty) {
      if (!_valid.hasMatch(next)) return false;
      candidate = na.ShortcutManager.instance.registerWithOptions(
        na.ShortcutOptions(
          accelerator: next,
          callback: open,
          description: 'Translate with Liftgate',
          scope: na.ShortcutScope.global,
          enabled: true,
        ),
      );
      if (candidate == null) return false;
    }
    try {
      save?.update((p) => p['translation_shortcut'] = next);
    } catch (_) {
      if (candidate != null) {
        na.ShortcutManager.instance.unregisterWithId(candidate.id);
      }
      rethrow;
    }
    dispose();
    accelerator = next;
    _registered = candidate;
    return true;
  }

  void dispose() {
    if (_registered case final binding?) {
      na.ShortcutManager.instance.unregisterWithId(binding.id);
      _registered = null;
    }
  }
}
