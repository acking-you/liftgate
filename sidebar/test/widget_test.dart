import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:liftgate_sidebar/main.dart';
import 'package:liftgate_sidebar/ui/panel_frame.dart';
import 'package:liftgate_sidebar/ui/panel_disclosure.dart';
import 'package:liftgate_sidebar/ui/setting_rows.dart';
import 'package:liftgate_sidebar/features/desktop/controller.dart'
    show DesktopController;
import 'package:liftgate_sidebar/features/desktop/input_device.dart';
import 'package:material_ui/material_ui.dart';
import 'package:liftgate_sidebar/features/gateway/backend.dart';
import 'package:liftgate_sidebar/config/sidebar_config.dart';
import 'package:liftgate_sidebar/config/preferences_store.dart';
import 'package:liftgate_sidebar/features/translation/translation_controller.dart';
import 'package:liftgate_sidebar/features/gateway/snapshot.dart';
import 'package:liftgate_sidebar/platform/desktop_shell.dart';
import 'package:liftgate_sidebar/app/sidebar_controller.dart';

class _FakeBackend implements SidebarBackend {
  final openedRoutes = <(SidebarTarget, String?)>[];
  final reads = <(String?, bool)>[];
  final writes = <(SidebarTarget, String)>[];
  Completer<void>? delay;
  Completer<void>? commandDelay;
  String? newOrigin;
  @override
  Future<SidebarSnapshot> fetchSnapshot({
    required bool refreshQuota,
    String? targetOverride,
  }) async {
    reads.add((targetOverride, refreshQuota));
    if (delay != null) await delay!.future;
    final remote = targetOverride != null && targetOverride != 'local';
    return SidebarSnapshot.fromJson({
      'generated_at_unix_ms': 1766800000000,
      'gateway': {
        'connected': true,
        'mode': remote ? 'remote' : 'local',
        'target_name': targetOverride ?? 'Local',
        'base_url':
            newOrigin ??
            (remote
                ? 'https://$targetOverride.example'
                : 'http://127.0.0.1:61800'),
      },
      'overview': {'logged_in_count': 1, 'total_count': 1},
      'instances': [
        {
          'id': 'codex',
          'display_name': 'Codex',
          'brand_key': 'codex',
          'active': !remote,
          'logged_in': true,
          'readiness': 'ready',
          'default_model': 'gpt-5.4',
        },
      ],
    });
  }

  @override
  Future<void> openWebRoute(SidebarTarget target, String? route) async {
    openedRoutes.add((target, route));
  }

  @override
  Future<void> setActiveProvider(SidebarTarget target, String id) async {
    writes.add((target, id));
    await commandDelay?.future;
  }

  @override
  Future<void> startLocalGateway(SidebarTarget target) async {}
}

class _TranslatingGateway extends _FakeBackend implements TranslationBackend {
  final starts = <JsonMap>[];
  final replies = <Completer<JsonMap>>[];
  @override
  Future<JsonMap> translation(JsonMap command) async {
    if (command.containsKey('catalog')) {
      return {
        'translation_v1': [
          {
            'provider': 'agy',
            'revision': 'a',
            'models': ['test'],
            'preferred': 'test',
          },
        ],
      };
    }
    if (command['start'] case final JsonMap start) {
      starts.add(start);
      replies.add(Completer<JsonMap>());
      return {'ok': true};
    }
    if (command.containsKey('reset')) return {'ok': true};
    if (command.containsKey('next')) return replies.last.future;
    throw StateError('Unexpected command');
  }

  void partial() {
    replies.last.complete({
      'events': [
        {'type': 'delta', 'text': 'first fragment'},
      ],
    });
    replies.add(Completer<JsonMap>());
  }

  void complete() {
    replies.last.complete({
      'events': [
        {'type': 'delta', 'text': 'result'},
        {
          'type': 'completed',
          'turn': starts.length,
          'reused': starts.length > 1,
        },
      ],
    });
  }
}

class _RecordingDesktopShell implements DesktopShell {
  final dragChanges = <bool>[];
  @override
  Future<void> watchDrags(bool enabled) async {
    if (rejectDrags) throw StateError('monitor unavailable');
    dragChanges.add(enabled);
  }

  bool rejectDrags = false;

  int hides = 0;
  @override
  void hide() => hides++;

  @override
  String? get shortcutHint => "Ctrl+Shift+L";
  @override
  void dispose() {}
  @override
  Future<void> applyLayout({
    required DockPlacement placement,
    required bool expanded,
    bool updateFocus = true,
  }) async {}
  @override
  Future<void> quit() async {}

  @override
  Future<void> initialize({
    required DockPlacement placement,
    required bool expanded,
    required bool zh,
    required VoidCallback onToggle,
    required VoidCallback onBlur,
    required List<TrayAction> actions,
    required VoidCallback onQuit,
  }) async {}

  @override
  Future<void> updateTraySummary(
    String? summaryText, {
    required bool zh,
  }) async {}
}

class _InputSettings extends DesktopController {
  _InputSettings()
    : super(null, () => false, (_) {}, const SidebarLaunchConfig(), () {});

  int serial = 0;
  JsonMap settings = {
    'enabled': false,
    'mouse': {
      'devices': [],
      'defaults': {'pointerSpeed': 10, 'linesPerNotch': 3},
    },
    'keyboard': {'devices': [], 'defaultStyle': 'windows'},
    'futureField': 42,
  };

  @override
  Future<JsonMap?> call(Object command) async {
    if (command is Map && command.containsKey('wait')) return null;
    if (command case {'apply': final JsonMap next}) settings = next;
    return {
      'owner': true,
      'seq': ++serial,
      'input': {
        'settings': settings,
        'devices': [
          {
            'id': 'mouse-1',
            'kind': 'mouse',
            'name': 'Office',
            'connected': true,
          },
          {
            'id': 'keyboard-1',
            'kind': 'keyboard',
            'name': 'Dual mode',
            'connected': true,
            'hasModeSwitch': true,
            'layout': 'mac',
          },
          {
            'id': 'pad-1',
            'kind': 'trackpad',
            'name': 'Touch',
            'connected': true,
          },
        ],
      },
    };
  }
}

void main() {
  testWidgets(
    'returning to a panel keeps scroll offsets separate from expanded sections',
    (tester) async {
      Future<void> page(String name) async {
        await tester.pumpWidget(
          MaterialApp(
            home: Material(
              child: PanelFrame(
                title: name,
                zh: false,
                top: true,
                onCollapse: () {},
                scrollKey: name,
                footer: const SizedBox.shrink(),
                child: name == 'system'
                    ? const Column(
                        children: [
                          SizedBox(height: 445),
                          PanelDisclosure(
                            title: Text('Excluded apps'),
                            children: [SizedBox(height: 150), Text('App list')],
                          ),
                          PanelDisclosure(
                            title: Text('More shortcuts'),
                            children: [
                              Text('First shortcut'),
                              SizedBox(height: 1100),
                            ],
                          ),
                          SizedBox(height: 1100),
                        ],
                      )
                    : const Text('Home'),
              ),
            ),
          ),
        );
        await tester.pumpAndSettle();
      }

      await page('system');
      await tester.tap(find.text('Excluded apps'));
      await tester.pumpAndSettle();
      expect(find.text('App list').hitTestable(), findsOneWidget);
      expect(find.text('Excluded apps').hitTestable(), findsOneWidget);
      await page('home');
      await page('system');
      final content = find.byType(SingleChildScrollView);
      await tester.drag(content, const Offset(0, -145));
      await tester.pumpAndSettle();
      double offset() => tester
          .state<ScrollableState>(find.byType(Scrollable).first)
          .position
          .pixels;
      final before = offset();
      expect(before, greaterThan(0));
      await page('home');
      await page('system');
      expect(offset(), before);
      expect(find.text('Excluded apps'), findsOneWidget);
      await tester.tap(find.text('More shortcuts'));
      await tester.pumpAndSettle();
      expect(find.text('More shortcuts').hitTestable(), findsOneWidget);
      expect(find.text('First shortcut').hitTestable(), findsOneWidget);
    },
  );

  test('rapid device edits preserve the previous write, defaults and unknown settings', () async {
    final d = _InputSettings();
    addTearDown(d.dispose);
    await d.run('status');
    final device = InputDevice.read(d.input!)
        .singleWhere((e) => e.kind == 'mouse');
    await Future.wait([
      d.editInput((s) => s['mouse']['defaults']['pointerSpeed'] = 15),
      d.editInput((s) {
        final JsonMap mouse = s['mouse'];
        final entry = device.defaults(mouse);
        entry['profile']['linesPerNotch'] = 7;
        mouse['devices'].add(entry);
      }),
    ]);
    expect(d.settings['enabled'], false);
    expect(d.settings['futureField'], 42);
    final JsonMap mouse = d.settings['mouse'];
    expect(mouse['defaults'], {'pointerSpeed': 15, 'linesPerNotch': 3});
    expect(device.record(mouse)!['profile'], {
      'pointerSpeed': 15,
      'linesPerNotch': 7,
    });
  });

  testWidgets(
    'a switchable keyboard can confirm PC mode without changing the preset',
    (tester) async {
      final d = _InputSettings();
      addTearDown(d.dispose);
      await d.run('status');
      final device = InputDevice.read(d.input!)
          .singleWhere((e) => e.switchable);
      await tester.pumpWidget(
        MaterialApp(
          home: Material(
            child: SingleChildScrollView(
              child: DeviceControls(d, device, d.settings['keyboard']),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.textContaining('Check mode'), findsOneWidget);
      await tester.tap(
        find.descendant(
          of: find.byType(PanelSegments<String>),
          matching: find.text('Windows'),
        ),
      );
      await tester.pumpAndSettle();
      final JsonMap keyboard = d.settings['keyboard'];
      expect(device.record(keyboard), {
        'id': device.id,
        'name': device.name,
        'layout': 'pc',
        'style': 'windows',
        'functionKeys': 'standard',
      });
      expect(keyboard['defaultStyle'], 'windows');
      expect(d.settings['enabled'], false);
    },
  );

  testWidgets(
    'an edited or retargeted translation never replays a queued submission',
    (tester) async {
      tester.platformDispatcher.accessibilityFeaturesTestValue =
          const FakeAccessibilityFeatures(disableAnimations: true);
      addTearDown(
        tester.platformDispatcher.clearAccessibilityFeaturesTestValue,
      );
      final backend = _TranslatingGateway();
      final c = SidebarController(
        launchConfig: const SidebarLaunchConfig(
          startExpanded: true,
          initialLocale: SidebarLocale.en,
        ),
        shell: _RecordingDesktopShell(),
        createBackend: () => backend,
        persistPrefs: false,
      );
      await c.initialize();
      addTearDown(c.dispose);
      addTearDown(tester.view.reset);
      tester.view.devicePixelRatio = 1;
      tester.view.physicalSize = const Size(412, 465);
      await tester.pumpWidget(LiftgateSidebarApp(controller: c));
      await tester.tap(find.byTooltip('Translate'));
      await tester.pumpAndSettle();
      final input = find.byType(TextField);
      expect(c.translation.focus.hasFocus, isTrue);
      c.translation.focus.unfocus();
      await tester.pump();
      c.openTranslation();
      await tester.pumpAndSettle();
      expect(c.translation.focus.hasFocus, isTrue);
      // A candidate-confirmation key or a line break must never reach the gateway.
      await tester.enterText(input, 'a');
      tester.testTextInput.updateEditingValue(
        const TextEditingValue(
          text: 'a',
          selection: TextSelection.collapsed(offset: 1),
          composing: TextRange(start: 0, end: 1),
        ),
      );
      await tester.pump();
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      expect(c.page, PanelPage.translation);
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.enterText(input, 'A');
      await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
      expect(backend.starts, isEmpty);
      await tester.enterText(input, 'A');
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.pumpAndSettle();
      expect(backend.starts, hasLength(1));
      backend.partial();
      await tester.pumpAndSettle();
      expect(find.text('first fragment'), findsOneWidget);
      expect(c.translation.busy, isTrue);
      expect(c.translation.focus.hasFocus, isTrue);
      await tester.enterText(input, 'B');
      await tester.pumpAndSettle();
      await tester.tap(find.text('Queue'));
      await tester.pumpAndSettle();
      expect(c.translation.queued, isTrue);
      await tester.enterText(input, 'C');
      backend.complete();
      await tester.pumpAndSettle();
      expect(c.translation.editor.text, 'C');
      expect(backend.starts, hasLength(1));
      c.toggleExpanded();
      await tester.pump();
      c.toggleExpanded();
      await tester.pumpAndSettle();
      expect(c.translation.focus.hasFocus, isTrue);
      await tester.tap(find.text('Translate ↵'));
      await tester.pumpAndSettle();
      await tester.enterText(input, 'D');
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.pumpAndSettle();
      backend.complete();
      await tester.pumpAndSettle();
      expect(backend.starts.map((s) => s['turn']['text']), ['A', 'C', 'D']);
      expect(
        backend.starts.map((s) => s['turn']['session']).toSet(),
        hasLength(1),
      );
      // The response and its completion arrived in one batch. Preserve
      // it while the queued request starts, even before the next frame.
      expect(find.text('result'), findsOneWidget);
      backend.partial();
      await tester.pumpAndSettle();
      expect(find.text('first fragment'), findsOneWidget);
      expect(find.text('result'), findsOneWidget);
      await tester.enterText(input, 'E');
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      expect(c.translation.queued, isTrue);
      await c.switchGatewayTarget('other');
      backend.complete();
      await tester.pumpAndSettle();
      expect(backend.starts, hasLength(3));
      expect(c.translation.editor.text, 'E');
      c.importText('read-only selection', fromSelection: true);
      expect(c.hasIncoming, isTrue);
      c.toggleSelection(false);
      expect(c.hasIncoming, isFalse);
      expect(c.translation.editor.text, 'E');
      // Automatic submission is scoped to an opted-in selection, never
      // a stale import or a subsequent edit while the catalog is loading.
      c.toggleSelection(true);
      c.toggleAutoTranslate(true);
      c.translation.clear();
      c.importText('selection', fromSelection: true);
      c.translation.editor.text = 'manual';
      c.translation.changed(edit: true);
      await tester.pumpAndSettle();
      expect(backend.starts, hasLength(3));
      c.translation.clear();
      c.importText('file');
      await tester.pumpAndSettle();
      expect(backend.starts, hasLength(3));
      c.translation.clear();
      c.importText('selected', fromSelection: true);
      await tester.pumpAndSettle();
      expect(backend.starts.last['turn']['text'], 'selected');
      backend.complete();
      await tester.pumpAndSettle();
      c.importText('second selection', fromSelection: true);
      await tester.pumpAndSettle();
      expect(c.hasIncoming, isFalse);
      expect(backend.starts.last['turn']['text'], 'second selection');
      c.importText('withdraw before send', fromSelection: true);
      await tester.pumpAndSettle();
      expect(c.translation.queued, isTrue);
      c.toggleAutoTranslate(false);
      expect(c.translation.queued, isFalse);
      backend.complete();
      await tester.pumpAndSettle();
      c.importText('only fill', fromSelection: true);
      await tester.pumpAndSettle();
      expect(c.translation.editor.text, 'only fill');
      expect(backend.starts.last['turn']['text'], 'second selection');
      await tester.pumpWidget(const SizedBox());
    },
  );
  for (final edge in [DockPlacement.top, DockPlacement.bottomRight]) {
    testWidgets(
      'system theme and repeated dock clicks preserve the session at $edge',
      (tester) async {
        final backend = _FakeBackend();
        final shell = _RecordingDesktopShell();
        final c = SidebarController(
          launchConfig: SidebarLaunchConfig(initialEdge: edge),
          shell: shell,
          createBackend: () => backend,
          persistPrefs: false,
          systemIsZhResolver: () => false,
        );
        await c.initialize();
        addTearDown(c.dispose);
        addTearDown(tester.view.reset);
        final display = tester.platformDispatcher;
        addTearDown(display.clearPlatformBrightnessTestValue);
        display.platformBrightnessTestValue = Brightness.light;
        tester.view.devicePixelRatio = 1;
        Rect frame() => NativeDesktopShell.computeWindowRect(
          placement: edge,
          expanded: c.expanded,
          workArea: const Rect.fromLTWH(0, 0, 1440, 900),
        );
        final pointer = frame().center;
        tester.view.physicalSize = frame().size;
        await tester.pumpWidget(LiftgateSidebarApp(controller: c));
        await tester.tapAt(pointer - frame().topLeft);
        expect(c.expanded, isTrue);
        tester.view.physicalSize = frame().size;
        await tester.pumpAndSettle();
        await tester.tap(find.text('Codex'));
        await tester.pumpAndSettle();
        final reads = backend.reads.length;
        Color accent() =>
            Theme.of(tester.element(find.text('Codex'))).colorScheme.primary;
        expect(accent(), const Color(0xff256abf));
        display.platformBrightnessTestValue = Brightness.dark;
        await tester.pumpAndSettle();
        expect(accent(), const Color(0xff6da7ec));
        expect(c.gateway.selectedInstance?.id, 'codex');
        expect(backend.reads.length, reads);
        await tester.tap(find.text('Tokens today'));
        await tester.pumpAndSettle();
        expect(c.page, PanelPage.usage);
        await tester.sendKeyEvent(LogicalKeyboardKey.escape);
        await tester.pumpAndSettle();
        expect(c.page, PanelPage.accounts);
        expect(c.gateway.selectedInstance?.id, 'codex');
        await tester.sendKeyEvent(LogicalKeyboardKey.escape);
        await tester.pumpAndSettle();
        expect(c.gateway.selectedInstance, isNull);
        // A utility screen can open a second screen without losing its place.
        await tester.tap(find.byTooltip('Settings'));
        await tester.pumpAndSettle();
        await tester.tap(find.byTooltip('Switch gateway or open dashboard'));
        await tester.pumpAndSettle();
        expect(c.page, PanelPage.gateway);
        await tester.sendKeyEvent(LogicalKeyboardKey.escape);
        await tester.pumpAndSettle();
        expect(c.page, PanelPage.settings);
        await tester.sendKeyEvent(LogicalKeyboardKey.escape);
        await tester.pumpAndSettle();
        expect(backend.reads.length, reads);
        await tester.tapAt(pointer - frame().topLeft);
        expect(c.expanded, isFalse);
        tester.view.physicalSize = frame().size;
        await tester.pumpAndSettle();
        expect(shell.hides, 0);
        await tester.tap(find.bySemanticsLabel('Hide compact bar'));
        await tester.pumpAndSettle();
        expect(shell.hides, 1);
        expect(c.prefs.showCompactBar, isFalse);
        c.reopen(const SidebarLaunchConfig());
        tester.view.physicalSize = frame().size;
        await tester.pumpAndSettle();
        expect(c.expanded, isTrue);
        await tester.sendKeyEvent(LogicalKeyboardKey.escape);
        await tester.pumpAndSettle();
        expect(shell.hides, 2);
        expect(backend.writes, isEmpty);
        // A delayed end from a canceled drag cannot hide the next drop.
        c.setDrag(true);
        c.setDrag(false);
        c.setDrop(true);
        await tester.pump(const Duration(milliseconds: 300));
        expect(c.desktop.showDrop, isTrue);
        c.setDrop(false);
        expect(c.desktop.showDrop, isFalse);
      },
      variant: TargetPlatformVariant({
        edge == DockPlacement.top
            ? TargetPlatform.macOS
            : TargetPlatform.windows,
      }),
    );
  }

  test(
    'changing gateways discards old reads and commands for reused account IDs',
    () async {
      final backend = _FakeBackend();
      var available = false;
      final c = SidebarController(
        launchConfig: const SidebarLaunchConfig(),
        shell: _RecordingDesktopShell(),
        createBackend: () => available ? backend : throw StateError('offline'),
        persistPrefs: false,
      );
      addTearDown(c.dispose);
      await c.initialize();
      expect(c.gateway.error, isNotNull);
      c.showPage(PanelPage.settings);
      available = true;
      await c.gateway.refresh();
      expect(c.gateway.error, isNull);
      expect(c.page, PanelPage.settings);
      c.back();
      await c.switchGatewayTarget('first');
      c.gateway.selectInstance('codex');
      final old = c.gateway.selectedInstance!;
      backend.delay = Completer<void>();
      final read = c.gateway.refresh();
      for (var i = 0; i < 20; i++) {
        unawaited(c.gateway.refresh());
      }
      final switched = c.switchGatewayTarget('second');
      expect(c.gateway.snapshot, isNull);
      expect(c.gateway.selectedInstance, isNull);
      await c.gateway.setActiveProvider(old);
      await c.gateway.openWebRoute('/providers/codex');
      expect(backend.openedRoutes, isEmpty);
      expect(backend.reads.length, 3);
      for (var i = 0; i < 5; i++) {
        unawaited(c.gateway.refresh(forceQuota: true));
      }
      final displayed = <String?>[];
      c.addListener(
        () => displayed.add(c.gateway.snapshot?.gateway.targetName),
      );
      backend.delay!.complete();
      await Future.wait([read, switched]);
      expect(backend.reads, [
        (null, false),
        ('first', false),
        ('first', false),
        ('second', true),
      ]);
      expect(displayed, isNot(contains('first')));
      c.gateway.selectInstance('codex');
      await c.gateway.setActiveProvider(old);
      expect(backend.writes, isEmpty);
      await c.gateway.openWebRoute('/providers/codex');
      expect(backend.openedRoutes.single, (
        (selected: 'second', origin: 'https://second.example'),
        '/providers/codex',
      ));
      await c.gateway.setActiveProvider(c.gateway.selectedInstance!);
      expect(backend.writes.single, (
        (selected: 'second', origin: 'https://second.example'),
        'codex',
      ));

      // A saved target may be repointed outside this window while a command
      // is pending. Its completion must not affect the replacement gateway.
      await c.switchGatewayTarget('another');
      c.gateway.selectInstance('codex');
      backend.commandDelay = Completer<void>();
      final pending = c.gateway.setActiveProvider(c.gateway.selectedInstance!);
      await c.gateway.setActiveProvider(c.gateway.selectedInstance!);
      expect(backend.writes.length, 2);
      c.showPage(PanelPage.settings);
      backend.newOrigin = 'https://replacement.example';
      await c.gateway.refresh();
      final count = backend.reads.length;
      backend.commandDelay!.complete();
      await pending;
      expect(c.gateway.settingProvider, isFalse);
      expect(c.gateway.selectedInstance, isNull);
      expect(c.page, PanelPage.settings);
      expect(c.toastMessage, isNull);
      expect(backend.reads.length, count);
    },
  );

  test(
    'launch overrides preserve user preferences, unknown keys and saved target',
    () async {
      final dir = Directory.systemTemp.createTempSync('lg-sidebar-');
      addTearDown(() => dir.deleteSync(recursive: true));
      final file = File('${dir.path}/sidebar/prefs.json')
        ..createSync(recursive: true);
      final store = PreferencesStore(file.parent);
      file.deleteSync();
      expect(store.selectionPreferences(), (enabled: true, automatic: true));
      file.writeAsStringSync('{"selection_enabled":true}');
      expect(store.selectionPreferences(), (enabled: true, automatic: false));
      file.writeAsStringSync('{bad');
      expect(store.selectionPreferences(), (enabled: false, automatic: false));
      expect(file.readAsStringSync(), '{bad');
      const data = {
        'locale_zh': true,
        'target_override': 'office',
        'future': {'n': 42},
        'dock_placement': 'bottom-right',
      };
      file.writeAsStringSync(jsonEncode(data));
      final shell = _RecordingDesktopShell();
      Future<SidebarController> launch(List<String> args) async {
        final c = SidebarController(
          launchConfig: SidebarLaunchConfig.fromArgs([
            '--state-dir',
            dir.path,
            ...args,
          ]),
          shell: shell,
          createBackend: () => _FakeBackend(),
          systemIsZhResolver: () => false,
        );
        await c.initialize();
        return c;
      }

      final session = await launch([
        '--lang=auto',
        '--edge',
        'auto',
        '--listen',
        '61800',
      ]);
      expect(session.zh, isFalse);
      expect(session.prefs.dockPlacement, DockPlacement.auto);
      expect(session.prefs.targetOverride, isNull);
      // A second sidebar edited the same preferences after this one opened.
      final latest = {...data, 'refresh_seconds': 120};
      file.writeAsStringSync(jsonEncode(latest));
      session.togglePinned();
      session.dispose();
      expect(jsonDecode(file.readAsStringSync()), {...latest, 'pinned': true});
      final reopened = await launch([]);
      addTearDown(reopened.dispose);
      expect(reopened.zh, isTrue);
      expect(reopened.prefs.targetOverride, 'office');
      expect(reopened.prefs.dockPlacement, DockPlacement.bottomRight);
      reopened.setLocale(SidebarLocale.auto);
      final saved = jsonDecode(file.readAsStringSync()) as Map;
      expect(saved.containsKey('locale_zh'), isFalse);
      expect(saved['locale'], 'auto');
      await reopened.switchGatewayTarget(null);
      expect(
        jsonDecode(file.readAsStringSync()),
        isNot(contains('target_override')),
      );
      // A readable preferences file whose lock cannot be opened must not
      // resurrect the session retired by a successful gateway reset.
      const target = (selected: null, origin: 'https://example.test');
      const old = 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa';
      store.update((p) => p['translation_session:${target.origin}'] = old);
      final lock = File('${file.path}.lock')..deleteSync();
      Directory(lock.path).createSync();
      // The same failed lock must leave both the setting and the native
      // watch unchanged, for both enabling and disabling drag previews.
      await reopened.toggleDragHints(false);
      expect(reopened.dragHints, isTrue);
      expect(shell.dragChanges, isEmpty);
      expect(store.read('drag_hints'), isNull);
      Directory(lock.path).deleteSync();
      reopened.setDrag(true);
      await reopened.toggleDragHints(false);
      expect(reopened.desktop.showDrop, isFalse);
      expect(shell.dragChanges, [false]);
      lock.deleteSync();
      Directory(lock.path).createSync();
      await reopened.toggleDragHints(true);
      expect(reopened.dragHints, isFalse);
      expect(shell.dragChanges, [false]);
      expect(store.read('drag_hints'), isFalse);

      final backend = _TranslatingGateway();
      final controller = TranslationController(store)..attach(backend, target);
      addTearDown(controller.dispose);
      await controller.refresh();
      await controller.reset();
      expect(controller.failure, 'session_save');
      expect(store.read('translation_session:${target.origin}'), old);
      controller.editor.text = 'New session';
      controller.submit();
      expect(backend.starts.single['turn']['session'], isNot(old));
      backend.complete();
      await Future<void>.value();
      Directory(lock.path).deleteSync();

      shell.rejectDrags = true;
      await reopened.toggleDragHints(true);
      expect(reopened.dragHints, isFalse);
      expect(reopened.dragUnavailable, isTrue);
      expect(store.read('drag_hints'), isFalse);
      shell.rejectDrags = false;
      await reopened.toggleDragHints(true);
      expect(reopened.dragHints, isTrue);
      expect(reopened.dragUnavailable, isFalse);
      expect(shell.dragChanges, [false, true]);
      expect(store.read('drag_hints'), isTrue);

      file.writeAsStringSync('invalid user data');
      reopened.togglePinned();
      expect(file.readAsStringSync(), 'invalid user data');
    },
  );
}
