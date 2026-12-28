import 'dart:async';
import 'dart:math';

import 'package:flutter/widgets.dart';

import '../../config/preferences_store.dart';
import '../desktop/controller.dart';
import '../gateway/backend.dart';
import '../gateway/snapshot.dart';

typedef Model = ({String provider, String revision, String id});
typedef _Draft = ({
  int version,
  String session,
  Model model,
  String text,
  String language,
  String purpose,
  bool independent,
  bool automaticSelection,
  DateTime expires,
});

final _random = Random.secure();

String _id() {
  final bytes = List.generate(16, (_) => _random.nextInt(256));
  bytes[6] = bytes[6] & 15 | 64;
  bytes[8] = bytes[8] & 63 | 128;
  return bytes.map((n) => n.toRadixString(16).padLeft(2, '0')).join();
}

/// The editor lives across widget disposal. Only a successful terminal event
/// can release a second, explicitly confirmed draft.
class TranslationController extends ChangeNotifier {
  TranslationController(this._prefs, {this.desktop}) {
    final saved = _prefs?.read('translation_language');
    if (const [
      'english',
      'chinese',
      'japanese',
      'korean',
      'french',
      'german',
      'spanish',
    ].contains(saved)) {
      _language = saved as String;
    }
  }
  final DesktopController? desktop;
  String? selectionToken;
  String? source;
  String? mode;
  String purpose = 'translate';
  void setPurpose(String value) {
    if (purpose == value) return;
    purpose = value;
    changed();
  }

  void expireSelection() {
    if (selectionToken == null) return;
    selectionToken = null;
    notifyListeners();
  }

  Timer? _detect;
  bool selectionDraft = false;
  void fill(String text, [String? token, bool fromSelection = false]) {
    editor.value = TextEditingValue(
      text: text,
      selection: TextSelection.collapsed(offset: text.length),
    );
    changed(edit: true);
    selectionToken = token;
    selectionDraft = fromSelection;
    focus.requestFocus();
  }

  void lock() {
    selectionToken = null;
    if (queued) withdraw();
    stop();
    clear();
  }

  Future<bool> replace() async {
    final token = selectionToken;
    if (token == null || busy || previous || turn == null) return false;
    selectionToken = null;
    notifyListeners();
    try {
      return await DesktopController.platform.invokeMethod<bool>('replace', {
            'token': token,
            'text': result,
          }) ==
          true;
    } catch (_) {
      return false;
    }
  }

  final PreferencesStore? _prefs;
  final editor = TextEditingController();
  final focus = FocusNode();
  SidebarTarget? _target;
  TranslationBackend? _client;
  String? _session;
  // A retired ID can still be readable if persisting its replacement failed.
  // Keep that exception per gateway, including when switching away and back.
  final _localSessions = <String, String>{};
  int _version = 0;
  int _load = 0;
  int? _outputVersion;
  String? _action;
  _Draft? _queued;
  String? _language;
  String? failure;
  String result = '';
  String? queuedPredecessor;
  String? catalogError;
  Model? model;
  List<Model> choices = [];
  int? turn;
  int? cacheBps;
  bool? reused;
  bool independent = false;
  bool withdrawn = false;
  bool loading = false;
  bool _disposed = false;
  Timer? _erase;
  int outputKey = 0;
  bool get busy => _action != null;
  bool get queued => _queued != null;
  bool get composing =>
      editor.value.composing.isValid && !editor.value.composing.isCollapsed;
  bool get previous => _outputVersion != null && _outputVersion != _version;
  bool get tooLong => editor.text.runes.length > 8000;
  bool get canSubmit =>
      !queued &&
      (!busy || previous) &&
      !loading &&
      model != null &&
      !tooLong &&
      editor.text.trim().isNotEmpty;
  String get language =>
      _language ??
      (RegExp(r'[\u3400-\u9fff]').hasMatch(editor.text)
          ? 'english'
          : 'chinese');
  bool get automatic => _language == null;
  JsonMap get _destination => {
    'target_override': ?_target?.selected,
    'expected_base_url': _target?.origin,
  };

  void attach(TranslationBackend? client, SidebarTarget? target) {
    if (_target == target && _client == client) return;
    queuedPredecessor = null;
    _target = target;
    _session = null;
    _client = client;
    independent = false;
    _load++;
    choices = [];
    model = null;
    loading = false;
    catalogError = null;
    changed();
  }

  // Only a fresh shortcut selection can opt in. The normal draft,
  // clipboard, drops and OCR never arm an automatic submission.
  bool _submitSelection = false;
  void cancelSelectionSubmission() {
    _submitSelection = false;
    if (_queued?.automaticSelection == true) withdraw();
  }

  void translateSelection() {
    if (composing) return;
    setPurpose('translate');
    if (loading) {
      _submitSelection = true;
    } else if (catalogError == null) {
      submit(automaticSelection: true);
    }
  }

  Future<void> refresh({bool manual = false}) async {
    final client = _client;
    if (_disposed || loading || client == null || _target == null) return;
    final ticket = ++_load;
    loading = true;
    catalogError = null;
    notifyListeners();
    try {
      final reply = await client.translation({
        (manual ? 'refresh' : 'catalog'): _destination,
      });
      if (_disposed || ticket != _load) return;
      final list = <Model>[];
      for (final entry
          in (reply['translation_v1'] as List? ?? const []).cast<JsonMap>()) {
        final models = {
          entry['preferred'] as String,
          ...(entry['models'] as List).cast<String>(),
        };
        for (final id in models) {
          list.add((
            provider: entry['provider'] as String,
            revision: entry['revision'] as String,
            id: id,
          ));
        }
      }
      choices = list;
      catalogError =
          reply['failure'] as String? ?? (list.isEmpty ? 'empty' : null);
    } catch (_) {
      if (_disposed || ticket != _load) return;
      choices = [];
      catalogError = 'offline';
    }
    if (_disposed || ticket != _load) return;
    loading = false;
    final saved = _prefs?.read('translation_model:${_target!.origin}');
    final next =
        choices.where((m) => m == model).firstOrNull ??
        choices.where((m) => '${m.provider}/${m.id}' == saved).firstOrNull ??
        choices.firstOrNull;
    final submitPending =
        _submitSelection &&
        catalogError == null &&
        (model == null || model == next);
    _submitSelection = false;
    if (model != next) {
      model = next;
      changed();
    } else {
      notifyListeners();
    }
    if (submitPending) submit(automaticSelection: true);
  }

  void choose(Model next) {
    if (next == model) return;
    model = next;
    try {
      _prefs?.update(
        (p) => p['translation_model:${_target!.origin}'] =
            '${next.provider}/${next.id}',
      );
    } on Exception {
      /* Keep this window's choice in memory. */
    }
    changed();
  }

  void setLanguage(String? target) {
    if (target == _language) return;
    _language = target;
    try {
      _prefs?.update((p) => p['translation_language'] = target);
    } on Exception {
      /* in memory */
    }
    changed();
  }

  void setIndependent(bool value) {
    independent = value;
    changed();
  }

  void changed({bool edit = false}) {
    _submitSelection = false;
    if (edit) {
      selectionDraft = false;
      selectionToken = null;
      source = null;
      _detect?.cancel();
      if (desktop != null && !tooLong && editor.text.isNotEmpty) {
        final text = editor.text;
        _detect = Timer(const Duration(milliseconds: 140), () async {
          final data = await desktop!.call({'detect': text});
          if (!_disposed && editor.text == text) {
            source = data?['language'];
            notifyListeners();
          }
        });
      }
    }
    _version++;
    if (!busy && editor.text.isEmpty) withdrawn = false;
    if (queued) withdrawn = true;
    _queued = null;
    failure = null;
    _erase?.cancel();
    notifyListeners();
  }

  void withdraw() {
    _queued = null;
    withdrawn = true;
    notifyListeners();
  }

  void clear() {
    editor.clear();
    if (!busy) _clearResult();
    changed(edit: true);
  }

  void _clearResult({bool keepCompleted = false}) {
    // A short response may arrive entirely in the final event. Keep it
    // readable when the queued turn starts before Flutter's next frame.
    queuedPredecessor = keepCompleted ? result : null;
    result = '';
    turn = cacheBps = null;
    reused = null;
    mode = null;
    _outputVersion = null;
  }

  String _sessionId({bool reset = false}) {
    final key = 'translation_session:${_target?.origin}';
    if (!reset) {
      if (_localSessions[key] case final local?) return _session = local;
      final existing = _prefs?.read(key);
      if (existing is String && RegExp(r'^[0-9a-f]{32}$').hasMatch(existing)) {
        return _session = existing;
      }
      if (_session != null) return _session!;
    }
    var id = _id();
    try {
      _prefs?.update((p) {
        final saved = p[key];
        if (!reset &&
            saved is String &&
            RegExp(r'^[0-9a-f]{32}$').hasMatch(saved)) {
          id = saved;
        } else {
          p[key] = id;
        }
      });
      _localSessions.remove(key);
    } on Exception {
      _localSessions[key] = id;
    }
    return _session = id;
  }

  Future<void> reset() async {
    if (busy || _target == null) return;
    final previous = _sessionId();
    final next = _sessionId(reset: true);
    independent = false;
    clear();
    if (_localSessions.containsKey('translation_session:${_target?.origin}')) {
      failure = 'session_save';
      notifyListeners();
    }
    try {
      final reply = await _client?.translation({
        'reset': {'destination': _destination, 'session': previous},
      });
      if (reply?['ok'] == true) return;
    } on Exception {
      // New input must never return to an uncertain session.
    }
    if (!_disposed && _session == next && !busy) {
      failure = 'reset';
      notifyListeners();
    }
  }

  void submit({bool automaticSelection = false}) {
    _submitSelection = false;
    if (!canSubmit || composing) return;
    final draft = (
      version: _version,
      session: _sessionId(),
      model: model!,
      text: editor.text,
      language: language,
      purpose: purpose,
      independent: independent,
      automaticSelection: automaticSelection,
      expires: DateTime.now().add(const Duration(minutes: 2)),
    );
    withdrawn = false;
    if (busy) {
      _queued = draft;
      notifyListeners();
    } else {
      unawaited(_run(draft));
    }
  }

  Future<void> _run(_Draft draft, {bool fromQueue = false}) async {
    final client = _client;
    if (client == null || _target == null) return;
    final id = _id();
    _action = id;
    failure = null;
    _clearResult(keepCompleted: fromQueue);
    outputKey++;
    _outputVersion = draft.version;
    _erase?.cancel();
    independent = false;
    notifyListeners();
    var success = false;
    try {
      final start = await client.translation({
        'start': {
          'destination': _destination,
          'provider': draft.model.provider,
          'turn': {
            'model': draft.model.id,
            'revision': draft.model.revision,
            'action': id,
            'session': draft.session,
            'independent': draft.independent,
            'target': draft.language,
            if (draft.purpose != 'translate') 'purpose': draft.purpose,
            'text': draft.text,
          },
        },
      });
      if (start['ok'] != true) {
        if (_action == id) failure = start['failure'] as String? ?? 'offline';
      } else if (_action != id) {
        await client.translation({'stop': id});
      } else {
        while (_action == id && !success && failure == null) {
          final reply = await client.translation({'next': id});
          if (_action != id) return;
          if (reply['failure'] case final String error) {
            failure = error;
            break;
          }
          for (final event in (reply['events'] as List).cast<JsonMap>()) {
            switch (event['type']) {
              case 'delta':
                result += event['text'] as String;
              case 'completed':
                mode = event['mode'] as String?;
                reused = event['reused'] as bool;
                turn = event['turn'] as int;
                cacheBps = event['cache_hit_bps'] as int?;
                success = true;
              case 'failed':
                failure = event['reason'] as String;
              default:
                failure = 'incomplete';
            }
          }
          if (!success && failure == null) notifyListeners();
        }
      }
    } catch (_) {
      if (_action == id) {
        failure = 'offline';
        unawaited(_cancel(client, id));
      }
    }
    if (_action != id) return;
    _action = null;
    final pending = _queued;
    _queued = null;
    if (pending != null) {
      if (success &&
          pending.version == _version &&
          pending.model == model &&
          pending.session == _sessionId() &&
          DateTime.now().isBefore(pending.expires)) {
        unawaited(_run(pending, fromQueue: true));
        return;
      }
      withdrawn = true;
    }
    if (success && !previous) {
      _erase = Timer(const Duration(minutes: 10), () {
        if (!focus.hasFocus && !busy && !previous) clear();
      });
    }
    notifyListeners();
  }

  Future<void> _cancel(TranslationBackend client, String id) async {
    try {
      await client.translation({'stop': id});
    } catch (_) {
      /* No automatic retry. */
    }
  }

  void stop() {
    final id = _action;
    if (id == null) return;
    _action = null;
    _queued = null;
    failure = 'stopped';
    if (_client case final client?) unawaited(_cancel(client, id));
    notifyListeners();
  }

  @override
  void dispose() {
    _disposed = true;
    _detect?.cancel();
    _erase?.cancel();
    if (_action case final id?) {
      _action = null;
      if (_client case final client?) unawaited(_cancel(client, id));
    }
    editor.dispose();
    focus.dispose();
    super.dispose();
  }
}
