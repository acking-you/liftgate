import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:liftgate_sidebar/main.dart';
import 'package:material_ui/material_ui.dart';
import 'package:liftgate_sidebar/ffi/sidebar_ffi.dart';
import 'package:liftgate_sidebar/models/sidebar_models.dart';
import 'package:liftgate_sidebar/platform/desktop_shell.dart';
import 'package:liftgate_sidebar/state/sidebar_controller.dart';

class _FakeBackend implements SidebarBackend {
  final openedRoutes = <(SidebarTarget, String?)>[];
  final reads = <(String?, bool)>[];
  final writes = <(SidebarTarget, String)>[];
  Completer<void>? delay;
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
        'base_url': remote
            ? 'https://$targetOverride.example'
            : 'http://127.0.0.1:61800',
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
  }

  @override
  Future<void> startLocalGateway(SidebarTarget target) async {}
}

class _RecordingDesktopShell implements DesktopShell {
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
    required VoidCallback onRefreshQuota,
    required void Function(String? route) onOpenWeb,
    required VoidCallback onQuit,
  }) async {}

  @override
  Future<void> updateTraySummary(
    String? summaryText, {
    required bool zh,
  }) async {}
}

void main() {
  for (final edge in [DockPlacement.top, DockPlacement.bottomRight]) {
    testWidgets(
      'system theme and repeated dock clicks preserve the session at $edge',
      (tester) async {
        final backend = _FakeBackend();
        final shell = _RecordingDesktopShell();
        final c = SidebarController(
          launchConfig: SidebarLaunchConfig(initialEdge: edge),
          shell: shell,
          backend: backend,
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
        expect(c.selectedInstance?.id, 'codex');
        expect(backend.reads.length, reads);
        await tester.tap(find.text('Tokens today'));
        await tester.pumpAndSettle();
        expect(c.page, PanelPage.usage);
        await tester.sendKeyEvent(LogicalKeyboardKey.escape);
        await tester.pumpAndSettle();
        expect(c.page, PanelPage.accounts);
        expect(c.selectedInstance?.id, 'codex');
        await tester.sendKeyEvent(LogicalKeyboardKey.escape);
        await tester.pumpAndSettle();
        expect(c.selectedInstance, isNull);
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
      final c = SidebarController(
        launchConfig: const SidebarLaunchConfig(),
        shell: _RecordingDesktopShell(),
        backend: backend,
        persistPrefs: false,
      );
      addTearDown(c.dispose);
      await c.initialize();
      await c.switchGatewayTarget('first');
      c.selectInstance('codex');
      final old = c.selectedInstance!;
      backend.delay = Completer<void>();
      final read = c.refresh();
      for (var i = 0; i < 20; i++) {
        unawaited(c.refresh());
      }
      final switched = c.switchGatewayTarget('second');
      expect(c.snapshot, isNull);
      expect(c.selectedInstance, isNull);
      await c.setActiveProvider(old);
      await c.openWebRoute('/providers/codex');
      expect(backend.openedRoutes, isEmpty);
      expect(backend.reads.length, 3);
      for (var i = 0; i < 5; i++) {
        unawaited(c.refresh(forceQuota: true));
      }
      final displayed = <String?>[];
      c.addListener(() => displayed.add(c.snapshot?.gateway.targetName));
      backend.delay!.complete();
      await Future.wait([read, switched]);
      expect(backend.reads, [
        (null, false),
        ('first', false),
        ('first', false),
        ('second', true),
      ]);
      expect(displayed, isNot(contains('first')));
      c.selectInstance('codex');
      await c.setActiveProvider(old);
      expect(backend.writes, isEmpty);
      await c.openWebRoute('/providers/codex');
      expect(backend.openedRoutes.single, (
        (selected: 'second', origin: 'https://second.example'),
        '/providers/codex',
      ));
      await c.setActiveProvider(c.selectedInstance!);
      expect(backend.writes.single, (
        (selected: 'second', origin: 'https://second.example'),
        'codex',
      ));
    },
  );

  test(
    'launch overrides preserve user preferences, unknown keys and saved target',
    () async {
      final dir = Directory.systemTemp.createTempSync('lg-sidebar-');
      addTearDown(() => dir.deleteSync(recursive: true));
      final file = File('${dir.path}/sidebar/prefs.json')
        ..createSync(recursive: true);
      const data = {
        'locale_zh': true,
        'target_override': 'office',
        'future': {'n': 42},
        'dock_placement': 'bottom-right',
      };
      file.writeAsStringSync(jsonEncode(data));
      Future<SidebarController> launch(List<String> args) async {
        final c = SidebarController(
          launchConfig: SidebarLaunchConfig.fromArgs([
            '--state-dir',
            dir.path,
            ...args,
          ]),
          shell: _RecordingDesktopShell(),
          backend: _FakeBackend(),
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
      file.writeAsStringSync('invalid user data');
      reopened.togglePinned();
      expect(file.readAsStringSync(), 'invalid user data');
    },
  );
}
