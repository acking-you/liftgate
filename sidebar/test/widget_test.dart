import 'package:material_ui/material_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:liftgate_sidebar/ffi/sidebar_ffi.dart';
import 'package:liftgate_sidebar/main.dart';
import 'package:liftgate_sidebar/models/sidebar_models.dart';
import 'package:liftgate_sidebar/platform/desktop_shell.dart';
import 'package:liftgate_sidebar/state/sidebar_controller.dart';

class _FakeBackend implements SidebarBackend {
  final List<String?> openedRoutes = <String?>[];
  String? switchedProvider;

  @override
  Future<SidebarSnapshot> fetchSnapshot({
    required bool refreshQuota,
    required bool cacheOnlyQuota,
    String? targetOverride,
  }) async {
    return SidebarSnapshot.fromJson(<String, dynamic>{
      'generated_at_unix_ms': 1766800000000,
      'gateway': <String, dynamic>{
        'connected': true,
        'starting': false,
        'mode': 'local',
        'target_name': 'Local :61800',
        'base_url': 'http://127.0.0.1:61800',
        'dashboard_url': 'http://127.0.0.1:61800/',
        'gateway_version': '0.3.64',
        'active_provider_id': 'codex',
        'available_targets': <Map<String, dynamic>>[
          <String, dynamic>{
            'id': 'local',
            'label': 'Local :61800',
            'address': 'http://127.0.0.1:61800',
            'is_remote': false,
            'selected': true,
          },
        ],
      },
      'web_links': <Map<String, dynamic>>[
        <String, dynamic>{
          'id': 'usage',
          'label_zh': '用量与配额',
          'label_en': 'Usage & Quota',
          'route': '/usage',
          'url': 'http://127.0.0.1:61800/#/usage',
        },
      ],
      'overview': <String, dynamic>{
        'logged_in_count': 2,
        'enabled_count': 2,
        'total_count': 2,
        'active_provider_id': 'codex',
        'primary_quota': <String, dynamic>{
          'provider_id': 'codex',
          'display_name': 'Codex',
          'brand_key': 'codex',
          'meter_label': '每周额度',
          'window_mins': 10080,
          'remaining_pct': 97.0,
          'used_pct': 3.0,
          'resets_at_unix_ms': DateTime.now().millisecondsSinceEpoch + 6 * 86400000,
          'status': 'active',
        },
        'tokens_1d': 16900000,
        'tokens_30d': 2600000000,
        'tokens_all': 14300000000,
        'cost_1d_usd': 8.45,
        'cost_30d_usd': 1301.0,
        'cost_all_usd': 4200.0,
        'cache_savings_30d_usd': 320.0,
        'calls_1d': 42,
        'calls_30d': 1250,
        'daily_cost_bars': <Map<String, dynamic>>[
          <String, dynamic>{
            'date_iso': '2026-12-27',
            'short_label': '12/27',
            'cost_usd': 8.45,
            'tokens': 16900000,
            'calls': 42,
          },
        ],
        'heatmap': <Map<String, dynamic>>[
          <String, dynamic>{
            'date_iso': '2026-12-27',
            'month': 12,
            'day': 27,
            'weekday': 6,
            'tokens': 16900000,
            'cost_usd': 8.45,
            'calls': 42,
            'level': 4,
          },
        ],
        'weekly_series': <Map<String, dynamic>>[],
        'cumulative_series': <Map<String, dynamic>>[],
      },
      'instances': <Map<String, dynamic>>[
        <String, dynamic>{
          'id': 'codex',
          'display_name': 'Codex',
          'driver': 'codex_app_server',
          'brand_key': 'codex',
          'family': 'stateful_session',
          'enabled': true,
          'active': true,
          'logged_in': true,
          'readiness': 'ready',
          'auth_source': 'cli',
          'default_model': 'gpt-5.4',
          'web_url': 'http://127.0.0.1:61800/#/providers/codex',
          'plan': 'Pro 5x',
          'credits_balance': '0',
          'credits_unlimited': false,
          'credits_milli': 0,
          'reset_credits': 2,
          'quota_blocked': false,
          'quota_cached': false,
          'quota_groups': <Map<String, dynamic>>[
            <String, dynamic>{
              'id': 'default',
              'label': 'Weekly',
              'meters': <Map<String, dynamic>>[
                <String, dynamic>{
                  'group_id': 'default',
                  'group_label': 'Weekly',
                  'id': 'weekly',
                  'label': '每周额度',
                  'window_mins': 10080,
                  'remaining_pct': 97.0,
                  'used_pct': 3.0,
                  'status': 'active',
                },
              ],
            },
          ],
          'primary_meter': <String, dynamic>{
            'group_id': 'default',
            'group_label': 'Weekly',
            'id': 'weekly',
            'label': '每周额度',
            'window_mins': 10080,
            'remaining_pct': 97.0,
            'used_pct': 3.0,
            'status': 'active',
          },
          'tokens_1d': 16900000,
          'tokens_30d': 2600000000,
          'tokens_all': 14300000000,
          'cost_1d_usd': 8.45,
          'cost_30d_usd': 1301.0,
          'cost_all_usd': 4200.0,
          'cache_savings_30d_usd': 320.0,
          'calls_1d': 42,
          'calls_30d': 1250,
          'unpriced_calls_30d': 0,
          'daily_cost_bars': <Map<String, dynamic>>[],
          'heatmap': <Map<String, dynamic>>[],
          'weekly_series': <Map<String, dynamic>>[],
          'cumulative_series': <Map<String, dynamic>>[],
        },
      ],
    });
  }

  @override
  Future<String?> openWebRoute(
    String? route, {
    String? targetOverride,
    bool launchBrowser = true,
  }) async {
    openedRoutes.add(route);
    return null;
  }

  @override
  Future<String?> setActiveProvider(
    String providerId, {
    String? targetOverride,
  }) async {
    switchedProvider = providerId;
    return null;
  }

  @override
  Future<String?> startLocalGateway() async => null;

  @override
  Future<void> dispose() async {}
}

class _RecordingDesktopShell extends NoopDesktopShell {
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
  Future<void> updateTraySummary(String? summaryText, {required bool zh}) async {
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

  test('SidebarLocale auto-detects OS Chinese/English locales and migrates legacy prefs', () {
    expect(
      SidebarLocale.detectSystemZh(
        platformLocales: const <Locale>[Locale('zh', 'CN')],
        environment: const <String, String>{},
      ),
      isTrue,
    );
    expect(
      SidebarLocale.detectSystemZh(
        platformLocales: const <Locale>[Locale('zh', 'TW'), Locale('en', 'US')],
        environment: const <String, String>{},
      ),
      isTrue,
    );
    expect(
      SidebarLocale.detectSystemZh(
        platformLocales: const <Locale>[Locale('en', 'US'), Locale('zh', 'CN')],
        environment: const <String, String>{},
      ),
      isFalse,
    );
    expect(
      SidebarLocale.detectSystemZh(
        platformLocales: const <Locale>[],
        localeName: 'C',
        environment: const <String, String>{'LANG': 'zh_CN.UTF-8'},
      ),
      isTrue,
    );
    expect(
      SidebarLocale.detectSystemZh(
        platformLocales: const <Locale>[Locale('en', 'US')],
        environment: const <String, String>{'LIFTGATE_LANG': 'zh'},
      ),
      isTrue,
    );

    final migratedEn = SidebarPrefs.fromJson(const <String, dynamic>{
      'locale_zh': false,
    });
    expect(migratedEn.locale, SidebarLocale.en);

    final freshDefault = SidebarPrefs.fromJson(const <String, dynamic>{});
    expect(freshDefault.locale, SidebarLocale.auto);

    final parsedArgs = SidebarLaunchConfig.fromArgs(
      const <String>['--edge=bottom-right', '--lang=en', '--expanded'],
    );
    expect(parsedArgs.initialEdge, DockPlacement.bottomRight);
    expect(parsedArgs.initialLocale, SidebarLocale.en);
    expect(parsedArgs.startExpanded, isTrue);
  });

  testWidgets('expands from compact pill, drills into provider detail, and opens Web link', (
    WidgetTester tester,
  ) async {
    tester.view.physicalSize = const Size(560, 680);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    final backend = _FakeBackend();
    final controller = SidebarController(
      launchConfig: const SidebarLaunchConfig(startExpanded: false),
      shell: NoopDesktopShell(),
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
  });

  testWidgets('auto-detects English locale, switches languages live, and updates tray', (
    WidgetTester tester,
  ) async {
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
  });
}
