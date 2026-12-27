import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:material_ui/material_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:liftgate_sidebar/ffi/sidebar_ffi.dart';
import 'package:liftgate_sidebar/main.dart';
import 'package:liftgate_sidebar/models/sidebar_models.dart';
import 'package:liftgate_sidebar/platform/desktop_shell.dart';
import 'package:liftgate_sidebar/state/sidebar_controller.dart';

class _FakeBackend implements SidebarBackend {
  final List<String?> openedRoutes = <String?>[];
  final reads = <(String?, bool)>[];
  final writes = <(SidebarTarget, String)>[];
  Completer<void>? delay;
  @override
  Future<SidebarSnapshot> fetchSnapshot({
    required bool refreshQuota,
    required bool cacheOnlyQuota,
    String? targetOverride,
  }) async {
    reads.add((targetOverride, refreshQuota));
    expect(cacheOnlyQuota, !refreshQuota);
    if (delay != null) await delay!.future;
    final remote = targetOverride != null && targetOverride != 'local';
    const meter = {
      'group_id': 'default',
      'group_label': 'Weekly',
      'id': 'weekly',
      'label': '每周额度',
      'window_mins': 10080,
      'remaining_pct': 97.0,
      'used_pct': 3.0,
    };
    const usage = {
      'tokens_1d': 16900000,
      'tokens_30d': 2600000000,
      'tokens_all': 14300000000,
      'cost_1d_usd': 8.45,
      'cost_30d_usd': 1301.0,
      'cache_savings_30d_usd': 320.0,
      'calls_30d': 1250,
      'first_day': '2026-06-29',
      'day_count': 182,
      'days': {
        '181': {'cost_usd': 8.45, 'tokens': 16900000, 'calls': 42},
      },
    };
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
      'web_links': [
        {
          'id': 'usage',
          'label_zh': '用量与配额',
          'label_en': 'Usage & Quota',
          'route': '/usage',
        },
      ],
      'overview': {
        ...usage,
        'logged_in_count': 1,
        'total_count': 1,
        'primary_quota': {
          'display_name': 'Codex',
          'brand_key': 'codex',
          'meter_label': '每周额度',
          'window_mins': 10080,
          'remaining_pct': 97.0,
          'resets_at_unix_ms':
              DateTime.now().millisecondsSinceEpoch + 6 * 86400000,
        },
      },
      'instances': [
        {
          ...usage,
          'id': 'codex',
          'display_name': 'Codex',
          'driver': 'codex_app_server',
          'brand_key': 'codex',
          'enabled': true,
          'active': !remote,
          'logged_in': true,
          'readiness': 'ready',
          'default_model': 'gpt-5.4',
          'plan': 'Pro 5x',
          'credits_balance': '0',
          'reset_credits': 2,
          'quota_groups': [
            {
              'meters': [meter],
            },
          ],
          'primary_meter': meter,
        },
      ],
    });
  }

  @override
  Future<void> openWebRoute(SidebarTarget target, String? route) async {
    openedRoutes.add(route);
  }

  @override
  Future<void> setActiveProvider(SidebarTarget target, String id) async {
    writes.add((target, id));
  }

  @override
  Future<void> startLocalGateway(SidebarTarget target) async {}
}

class _RecordingDesktopShell implements DesktopShell {
  @override
  void dispose() {}
  @override
  Future<void> applyLayout({
    required DockPlacement placement,
    required bool expanded,
    bool animate = true,
    bool focusOnExpand = true,
  }) async {}
  @override
  Future<void> quit() async {}
  final List<bool> trayZhUpdates = <bool>[];
  bool? initializedZh;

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
  }) async {
    initializedZh = zh;
  }

  @override
  Future<void> updateTraySummary(
    String? summaryText, {
    required bool zh,
  }) async {
    trayZhUpdates.add(zh);
  }
}

void main() {
  test('computeWindowRect anchors top-center on macOS and bottom-right on Windows/Linux', () {
    const workArea = Rect.fromLTWH(0, 28, 1920, 1012);

    final macCollapsed = NativeDesktopShell.computeWindowRect(
      placement: DockPlacement.top,
      expanded: false,
      workArea: workArea,
    );
    expect(macCollapsed.center.dx, closeTo(workArea.center.dx, 0.5));
    expect(macCollapsed.top, closeTo(workArea.top + 6, 0.5));

    final winCollapsed = NativeDesktopShell.computeWindowRect(
      placement: DockPlacement.bottomRight,
      expanded: false,
      workArea: workArea,
    );
    final winExpanded = NativeDesktopShell.computeWindowRect(
      placement: DockPlacement.bottomRight,
      expanded: true,
      workArea: workArea,
    );
    // Both collapsed and expanded share the exact bottom-right anchor so the panel grows upward.
    expect(winCollapsed.right, closeTo(winExpanded.right, 0.5));
    expect(winCollapsed.bottom, closeTo(winExpanded.bottom, 0.5));
    expect(winExpanded.top, lessThan(winCollapsed.top));
  });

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
      session.togglePinned();
      session.dispose();
      expect(jsonDecode(file.readAsStringSync()), {...data, 'pinned': true});
      final reopened = await launch([]);
      addTearDown(reopened.dispose);
      expect(reopened.zh, isTrue);
      expect(reopened.prefs.targetOverride, 'office');
      expect(reopened.prefs.dockPlacement, DockPlacement.bottomRight);
      reopened.setLocale(SidebarLocale.auto);
      final saved = jsonDecode(file.readAsStringSync()) as Map;
      expect(saved.containsKey('locale_zh'), isFalse);
      expect(saved['locale'], 'auto');
    },
  );

  testWidgets(
    'expands from compact pill, drills into provider detail, and opens Web link',
    (WidgetTester tester) async {
      tester.view.physicalSize = const Size(560, 680);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.reset);

      final backend = _FakeBackend();
      final controller = SidebarController(
        launchConfig: const SidebarLaunchConfig(startExpanded: false),
        shell: _RecordingDesktopShell(),
        backend: backend,
        persistPrefs: false,
        systemIsZhResolver: () => true,
      );
      await controller.initialize();
      addTearDown(controller.dispose);

      await tester.pumpWidget(LiftgateSidebarApp(controller: controller));
      await tester.pumpAndSettle();

      expect(find.textContaining('97%'), findsOneWidget);

      await tester.tap(find.textContaining('97%'));
      await tester.pumpAndSettle();

      expect(find.text('账号实例'), findsOneWidget);
      expect(find.text('Codex'), findsWidgets);

      await tester.tap(find.text('Codex').first);
      await tester.pumpAndSettle();

      expect(find.text('Pro 5x'), findsOneWidget);
      expect(find.text('2次'), findsOneWidget);
      expect(find.text('\$1,301'), findsOneWidget);
      expect(find.text('每周额度'), findsOneWidget);

      await tester.tap(find.text('Web'));
      await tester.pumpAndSettle();
      expect(backend.openedRoutes, contains('/providers/codex'));
    },
  );

  testWidgets(
    'auto-detects English locale, switches languages live, and updates tray',
    (WidgetTester tester) async {
      tester.view.physicalSize = const Size(560, 680);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.reset);

      var hostSystemIsZh = false;
      final shell = _RecordingDesktopShell();
      final controller = SidebarController(
        launchConfig: const SidebarLaunchConfig(startExpanded: true),
        shell: shell,
        backend: _FakeBackend(),
        persistPrefs: false,
        systemIsZhResolver: () => hostSystemIsZh,
      );
      await controller.initialize();
      addTearDown(controller.dispose);

      expect(shell.initializedZh, isFalse);
      expect(controller.prefs.locale, SidebarLocale.auto);
      expect(controller.zh, isFalse);

      await tester.pumpWidget(LiftgateSidebarApp(controller: controller));
      await tester.pumpAndSettle();

      // Overview renders clean English automatically on non-Chinese OS.
      expect(find.text('Account Instances'), findsOneWidget);
      expect(find.text('Total Cost'), findsOneWidget);
      expect(find.text('Token Activity'), findsOneWidget);

      // Detail view translates generic window meter labels cleanly to English.
      await tester.tap(find.text('Codex').first);
      await tester.pumpAndSettle();
      expect(find.text('Weekly Quota'), findsOneWidget);
      expect(find.text('2x'), findsOneWidget);

      // Live OS locale change while on Auto switches UI & tray to Chinese automatically.
      hostSystemIsZh = true;
      controller.handleSystemLocalesChanged();
      await tester.pumpAndSettle();
      expect(find.text('每周额度'), findsOneWidget);
      expect(find.text('2次'), findsOneWidget);
      expect(shell.trayZhUpdates.last, isTrue);

      // Manual override via SettingsSheet pins English even while OS is Chinese.
      controller.toggleSettings();
      await tester.pumpAndSettle();
      expect(find.text('自动'), findsNWidgets(2));
      await tester.tap(find.text('EN'));
      await tester.pumpAndSettle();
      expect(controller.prefs.locale, SidebarLocale.en);
      expect(find.text('Weekly Quota'), findsOneWidget);
      expect(find.text('Auto'), findsNWidgets(2));
      expect(shell.trayZhUpdates.last, isFalse);

      // Returning to Auto resumes following the host OS language (Chinese).
      await tester.tap(find.text('Auto').last);
      await tester.pumpAndSettle();
      expect(controller.prefs.locale, SidebarLocale.auto);
      expect(find.text('每周额度'), findsOneWidget);
    },
  );
}
