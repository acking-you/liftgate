import 'dart:io';
import 'dart:ui' show Locale, PlatformDispatcher;

enum DockPlacement {
  auto,
  top,
  bottomRight;

  static DockPlacement fromWire(String? raw) {
    switch (raw?.trim().toLowerCase()) {
      case 'top':
      case 'top-center':
      case 'notch':
        return DockPlacement.top;
      case 'bottom-right':
      case 'bottom':
      case 'corner':
      case 'right':
        return DockPlacement.bottomRight;
      default:
        return DockPlacement.auto;
    }
  }

  String toWire() {
    return switch (this) {
      DockPlacement.auto => 'auto',
      DockPlacement.top => 'top',
      DockPlacement.bottomRight => 'bottom-right',
    };
  }

  /// Resolves `auto` to macOS top-center bar or Windows/Linux bottom-right bar.
  DockPlacement resolvedForHost({bool? isMacOsOverride}) {
    if (this != DockPlacement.auto) return this;
    final isMac = isMacOsOverride ?? Platform.isMacOS;
    return isMac ? DockPlacement.top : DockPlacement.bottomRight;
  }
}

/// Language preference for the Liftgate floating sidebar HUD.
/// Defaults to `auto`, following the operating system's preferred language
/// (Chinese on any `zh*` locale, English otherwise).
enum SidebarLocale {
  auto,
  zh,
  en;

  static SidebarLocale fromWire(String? raw) {
    final normalized = raw?.trim().toLowerCase() ?? '';
    if (normalized.isEmpty ||
        normalized == 'auto' ||
        normalized == 'system') {
      return SidebarLocale.auto;
    }
    if (isChineseTag(normalized) || normalized == 'chinese') {
      return SidebarLocale.zh;
    }
    if (normalized == 'en' ||
        normalized.startsWith('en-') ||
        normalized.startsWith('en_') ||
        normalized == 'english') {
      return SidebarLocale.en;
    }
    return SidebarLocale.auto;
  }

  String toWire() {
    return switch (this) {
      SidebarLocale.auto => 'auto',
      SidebarLocale.zh => 'zh',
      SidebarLocale.en => 'en',
    };
  }

  /// Returns true when `raw` names any Chinese locale tag (for example `zh`,
  /// `zh-CN`, `zh_Hans`, `zh_TW.UTF-8`).
  static bool isChineseTag(String? raw) {
    if (raw == null) return false;
    final trimmed = raw.trim().toLowerCase();
    if (!trimmed.startsWith('zh')) return false;
    if (trimmed.length == 2) return true;
    final next = trimmed[2];
    return next == '-' || next == '_' || next == '.' || next == '@';
  }

  /// Auto-detects whether the host OS prefers Chinese (`zh*`) or English.
  static bool detectSystemZh({
    Iterable<Locale>? platformLocales,
    String? localeName,
    Map<String, String>? environment,
  }) {
    final env = environment ?? Platform.environment;
    final explicitEnv = env['LIFTGATE_LANG']?.trim();
    if (explicitEnv != null && explicitEnv.isNotEmpty) {
      final parsed = SidebarLocale.fromWire(explicitEnv);
      if (parsed == SidebarLocale.zh) return true;
      if (parsed == SidebarLocale.en) return false;
    }

    final locales = platformLocales ?? PlatformDispatcher.instance.locales;
    for (final loc in locales) {
      final code = loc.languageCode.trim();
      if (code.isNotEmpty) {
        return code.toLowerCase() == 'zh';
      }
    }

    final hostLocale = (localeName ?? Platform.localeName).trim();
    if (hostLocale.isNotEmpty &&
        hostLocale.toUpperCase() != 'C' &&
        hostLocale.toUpperCase() != 'POSIX') {
      return isChineseTag(hostLocale);
    }

    for (final key in const <String>['LC_ALL', 'LC_MESSAGES', 'LANG']) {
      final value = env[key]?.trim();
      if (value != null &&
          value.isNotEmpty &&
          value.toUpperCase() != 'C' &&
          value.toUpperCase() != 'POSIX') {
        return isChineseTag(value);
      }
    }

    return false;
  }

  bool resolveIsZh({
    bool? systemIsZhOverride,
    Iterable<Locale>? platformLocales,
    String? localeName,
    Map<String, String>? environment,
  }) {
    return switch (this) {
      SidebarLocale.zh => true,
      SidebarLocale.en => false,
      SidebarLocale.auto =>
        systemIsZhOverride ??
            detectSystemZh(
              platformLocales: platformLocales,
              localeName: localeName,
              environment: environment,
            ),
    };
  }
}

enum ActivityMode { daily, weekly, cumulative }

class SidebarLaunchConfig {
  const SidebarLaunchConfig({
    this.stateDir,
    this.listen,
    this.remote,
    this.initialEdge = DockPlacement.auto,
    this.initialLocale = SidebarLocale.auto,
    this.startExpanded = false,
  });

  final String? stateDir;
  final String? listen;
  final String? remote;
  final DockPlacement initialEdge;
  final SidebarLocale initialLocale;
  final bool startExpanded;

  factory SidebarLaunchConfig.fromArgs(List<String> args) {
    String? stateDir = Platform.environment['LIFTGATE_HOME'];
    String? listen;
    String? remote;
    var edge = DockPlacement.auto;
    var locale = SidebarLocale.fromWire(Platform.environment['LIFTGATE_LANG']);
    var expanded = false;

    for (var i = 0; i < args.length; i++) {
      final arg = args[i];
      if (arg == '--state-dir' && i + 1 < args.length) {
        stateDir = args[++i];
      } else if (arg.startsWith('--state-dir=')) {
        stateDir = arg.substring('--state-dir='.length);
      } else if ((arg == '--listen' || arg == '--port') && i + 1 < args.length) {
        listen = args[++i];
      } else if (arg.startsWith('--listen=')) {
        listen = arg.substring('--listen='.length);
      } else if (arg == '--remote' && i + 1 < args.length) {
        remote = args[++i];
      } else if (arg.startsWith('--remote=')) {
        remote = arg.substring('--remote='.length);
      } else if (arg == '--edge' && i + 1 < args.length) {
        edge = DockPlacement.fromWire(args[++i]);
      } else if (arg.startsWith('--edge=')) {
        edge = DockPlacement.fromWire(arg.substring('--edge='.length));
      } else if ((arg == '--lang' || arg == '--locale') && i + 1 < args.length) {
        locale = SidebarLocale.fromWire(args[++i]);
      } else if (arg.startsWith('--lang=')) {
        locale = SidebarLocale.fromWire(arg.substring('--lang='.length));
      } else if (arg.startsWith('--locale=')) {
        locale = SidebarLocale.fromWire(arg.substring('--locale='.length));
      } else if (arg == '--expanded') {
        expanded = true;
      }
    }

    return SidebarLaunchConfig(
      stateDir: stateDir?.trim().isEmpty == true ? null : stateDir?.trim(),
      listen: listen?.trim().isEmpty == true ? null : listen?.trim(),
      remote: remote?.trim().isEmpty == true ? null : remote?.trim(),
      initialEdge: edge,
      initialLocale: locale,
      startExpanded: expanded,
    );
  }

  Map<String, dynamic> toRustConfigJson() => <String, dynamic>{
        if (stateDir != null) 'state_dir': stateDir,
        if (listen != null) 'listen': listen,
        if (remote != null) 'remote': remote,
      };
}

class SidebarPrefs {
  const SidebarPrefs({
    this.dockPlacement = DockPlacement.auto,
    this.pinned = false,
    this.autoCollapseOnBlur = true,
    this.refreshSeconds = 30,
    this.locale = SidebarLocale.auto,
    this.showOfflineInstances = true,
    this.targetOverride,
  });

  final DockPlacement dockPlacement;
  final bool pinned;
  final bool autoCollapseOnBlur;
  final int refreshSeconds;
  final SidebarLocale locale;
  final bool showOfflineInstances;
  final String? targetOverride;

  SidebarPrefs copyWith({
    DockPlacement? dockPlacement,
    bool? pinned,
    bool? autoCollapseOnBlur,
    int? refreshSeconds,
    SidebarLocale? locale,
    bool? showOfflineInstances,
    String? targetOverride,
    bool clearTargetOverride = false,
  }) {
    return SidebarPrefs(
      dockPlacement: dockPlacement ?? this.dockPlacement,
      pinned: pinned ?? this.pinned,
      autoCollapseOnBlur: autoCollapseOnBlur ?? this.autoCollapseOnBlur,
      refreshSeconds: refreshSeconds ?? this.refreshSeconds,
      locale: locale ?? this.locale,
      showOfflineInstances: showOfflineInstances ?? this.showOfflineInstances,
      targetOverride:
          clearTargetOverride ? null : (targetOverride ?? this.targetOverride),
    );
  }

  factory SidebarPrefs.fromJson(Map<String, dynamic> json) {
    final refreshRaw = (json['refresh_seconds'] as num?)?.toInt() ?? 30;
    final rawLocale = json['locale'] as String?;
    final legacyZh = json['locale_zh'] as bool?;
    final locale = rawLocale != null
        ? SidebarLocale.fromWire(rawLocale)
        : (legacyZh != null
            ? (legacyZh ? SidebarLocale.zh : SidebarLocale.en)
            : SidebarLocale.auto);
    return SidebarPrefs(
      dockPlacement: DockPlacement.fromWire(json['dock_placement'] as String?),
      pinned: (json['pinned'] as bool?) ?? false,
      autoCollapseOnBlur: (json['auto_collapse_on_blur'] as bool?) ?? true,
      refreshSeconds: refreshRaw.clamp(10, 300),
      locale: locale,
      showOfflineInstances: (json['show_offline_instances'] as bool?) ?? true,
      targetOverride: json['target_override'] as String?,
    );
  }

  Map<String, dynamic> toJson() => <String, dynamic>{
        'dock_placement': dockPlacement.toWire(),
        'pinned': pinned,
        'auto_collapse_on_blur': autoCollapseOnBlur,
        'refresh_seconds': refreshSeconds,
        'locale': locale.toWire(),
        'show_offline_instances': showOfflineInstances,
        if (targetOverride != null) 'target_override': targetOverride,
      };
}

class SidebarSnapshot {
  const SidebarSnapshot({
    required this.generatedAtUnixMs,
    required this.gateway,
    required this.webLinks,
    required this.overview,
    required this.instances,
  });

  final int generatedAtUnixMs;
  final SidebarGatewayInfo gateway;
  final List<SidebarWebLink> webLinks;
  final SidebarOverview overview;
  final List<SidebarInstance> instances;

  factory SidebarSnapshot.fromJson(Map<String, dynamic> json) {
    return SidebarSnapshot(
      generatedAtUnixMs: (json['generated_at_unix_ms'] as num?)?.toInt() ?? 0,
      gateway: SidebarGatewayInfo.fromJson(
        (json['gateway'] as Map<String, dynamic>?) ?? const {},
      ),
      webLinks: ((json['web_links'] as List<dynamic>?) ?? const [])
          .map((e) => SidebarWebLink.fromJson(e as Map<String, dynamic>))
          .toList(growable: false),
      overview: SidebarOverview.fromJson(
        (json['overview'] as Map<String, dynamic>?) ?? const {},
      ),
      instances: ((json['instances'] as List<dynamic>?) ?? const [])
          .map((e) => SidebarInstance.fromJson(e as Map<String, dynamic>))
          .toList(growable: false),
    );
  }
}

class SidebarGatewayInfo {
  const SidebarGatewayInfo({
    required this.connected,
    required this.starting,
    required this.mode,
    required this.targetName,
    required this.baseUrl,
    required this.dashboardUrl,
    this.gatewayVersion,
    this.activeProviderId,
    this.error,
    required this.availableTargets,
  });

  final bool connected;
  final bool starting;
  final String mode;
  final String targetName;
  final String baseUrl;
  final String dashboardUrl;
  final String? gatewayVersion;
  final String? activeProviderId;
  final String? error;
  final List<SidebarTargetOption> availableTargets;

  factory SidebarGatewayInfo.fromJson(Map<String, dynamic> json) {
    return SidebarGatewayInfo(
      connected: (json['connected'] as bool?) ?? false,
      starting: (json['starting'] as bool?) ?? false,
      mode: (json['mode'] as String?) ?? 'local',
      targetName: (json['target_name'] as String?) ?? 'Local',
      baseUrl: (json['base_url'] as String?) ?? 'http://127.0.0.1:61800',
      dashboardUrl: (json['dashboard_url'] as String?) ?? 'http://127.0.0.1:61800/',
      gatewayVersion: json['gateway_version'] as String?,
      activeProviderId: json['active_provider_id'] as String?,
      error: json['error'] as String?,
      availableTargets: ((json['available_targets'] as List<dynamic>?) ?? const [])
          .map((e) => SidebarTargetOption.fromJson(e as Map<String, dynamic>))
          .toList(growable: false),
    );
  }
}

class SidebarTargetOption {
  const SidebarTargetOption({
    required this.id,
    required this.label,
    required this.address,
    required this.isRemote,
    required this.selected,
  });

  final String id;
  final String label;
  final String address;
  final bool isRemote;
  final bool selected;

  factory SidebarTargetOption.fromJson(Map<String, dynamic> json) {
    return SidebarTargetOption(
      id: (json['id'] as String?) ?? 'local',
      label: (json['label'] as String?) ?? 'Local',
      address: (json['address'] as String?) ?? '',
      isRemote: (json['is_remote'] as bool?) ?? false,
      selected: (json['selected'] as bool?) ?? false,
    );
  }
}

class SidebarWebLink {
  const SidebarWebLink({
    required this.id,
    required this.labelZh,
    required this.labelEn,
    required this.route,
    required this.url,
  });

  final String id;
  final String labelZh;
  final String labelEn;
  final String route;
  final String url;

  String label({required bool zh}) => zh ? labelZh : labelEn;

  factory SidebarWebLink.fromJson(Map<String, dynamic> json) {
    return SidebarWebLink(
      id: (json['id'] as String?) ?? '',
      labelZh: (json['label_zh'] as String?) ?? '',
      labelEn: (json['label_en'] as String?) ?? '',
      route: (json['route'] as String?) ?? '/',
      url: (json['url'] as String?) ?? '',
    );
  }
}

class SidebarOverview {
  const SidebarOverview({
    required this.loggedInCount,
    required this.enabledCount,
    required this.totalCount,
    this.activeProviderId,
    this.primaryQuota,
    required this.tokens1d,
    required this.tokens30d,
    required this.tokensAll,
    required this.cost1dUsd,
    required this.cost30dUsd,
    required this.costAllUsd,
    required this.cacheSavings30dUsd,
    required this.calls1d,
    required this.calls30d,
    required this.dailyCostBars,
    required this.heatmap,
    required this.weeklySeries,
    required this.cumulativeSeries,
  });

  final int loggedInCount;
  final int enabledCount;
  final int totalCount;
  final String? activeProviderId;
  final SidebarPillQuota? primaryQuota;
  final int tokens1d;
  final int tokens30d;
  final int tokensAll;
  final double cost1dUsd;
  final double cost30dUsd;
  final double costAllUsd;
  final double cacheSavings30dUsd;
  final int calls1d;
  final int calls30d;
  final List<SidebarDayPoint> dailyCostBars;
  final List<SidebarHeatmapCell> heatmap;
  final List<SidebarWeekPoint> weeklySeries;
  final List<SidebarCumulativePoint> cumulativeSeries;

  factory SidebarOverview.fromJson(Map<String, dynamic> json) {
    return SidebarOverview(
      loggedInCount: (json['logged_in_count'] as num?)?.toInt() ?? 0,
      enabledCount: (json['enabled_count'] as num?)?.toInt() ?? 0,
      totalCount: (json['total_count'] as num?)?.toInt() ?? 0,
      activeProviderId: json['active_provider_id'] as String?,
      primaryQuota: json['primary_quota'] == null
          ? null
          : SidebarPillQuota.fromJson(json['primary_quota'] as Map<String, dynamic>),
      tokens1d: (json['tokens_1d'] as num?)?.toInt() ?? 0,
      tokens30d: (json['tokens_30d'] as num?)?.toInt() ?? 0,
      tokensAll: (json['tokens_all'] as num?)?.toInt() ?? 0,
      cost1dUsd: (json['cost_1d_usd'] as num?)?.toDouble() ?? 0,
      cost30dUsd: (json['cost_30d_usd'] as num?)?.toDouble() ?? 0,
      costAllUsd: (json['cost_all_usd'] as num?)?.toDouble() ?? 0,
      cacheSavings30dUsd: (json['cache_savings_30d_usd'] as num?)?.toDouble() ?? 0,
      calls1d: (json['calls_1d'] as num?)?.toInt() ?? 0,
      calls30d: (json['calls_30d'] as num?)?.toInt() ?? 0,
      dailyCostBars: ((json['daily_cost_bars'] as List<dynamic>?) ?? const [])
          .map((e) => SidebarDayPoint.fromJson(e as Map<String, dynamic>))
          .toList(growable: false),
      heatmap: ((json['heatmap'] as List<dynamic>?) ?? const [])
          .map((e) => SidebarHeatmapCell.fromJson(e as Map<String, dynamic>))
          .toList(growable: false),
      weeklySeries: ((json['weekly_series'] as List<dynamic>?) ?? const [])
          .map((e) => SidebarWeekPoint.fromJson(e as Map<String, dynamic>))
          .toList(growable: false),
      cumulativeSeries: ((json['cumulative_series'] as List<dynamic>?) ?? const [])
          .map((e) => SidebarCumulativePoint.fromJson(e as Map<String, dynamic>))
          .toList(growable: false),
    );
  }
}

class SidebarPillQuota {
  const SidebarPillQuota({
    required this.providerId,
    required this.displayName,
    required this.brandKey,
    required this.meterLabel,
    this.windowMins,
    required this.remainingPct,
    required this.usedPct,
    this.resetsAtUnixMs,
    required this.status,
  });

  final String providerId;
  final String displayName;
  final String brandKey;
  final String meterLabel;
  final int? windowMins;
  final double remainingPct;
  final double usedPct;
  final int? resetsAtUnixMs;
  final String status;

  factory SidebarPillQuota.fromJson(Map<String, dynamic> json) {
    return SidebarPillQuota(
      providerId: (json['provider_id'] as String?) ?? '',
      displayName: (json['display_name'] as String?) ?? '',
      brandKey: (json['brand_key'] as String?) ?? 'liftgate',
      meterLabel: (json['meter_label'] as String?) ?? 'Quota',
      windowMins: (json['window_mins'] as num?)?.toInt(),
      remainingPct: (json['remaining_pct'] as num?)?.toDouble() ?? 0,
      usedPct: (json['used_pct'] as num?)?.toDouble() ?? 0,
      resetsAtUnixMs: (json['resets_at_unix_ms'] as num?)?.toInt(),
      status: (json['status'] as String?) ?? 'active',
    );
  }
}

class SidebarInstance {
  const SidebarInstance({
    required this.id,
    required this.displayName,
    required this.driver,
    required this.brandKey,
    required this.family,
    required this.enabled,
    required this.active,
    required this.loggedIn,
    required this.readiness,
    required this.authSource,
    required this.defaultModel,
    this.endpoint,
    required this.webUrl,
    this.plan,
    this.creditsBalance,
    required this.creditsUnlimited,
    required this.creditsMilli,
    this.resetCredits,
    required this.quotaBlocked,
    this.quotaNote,
    this.quotaError,
    this.quotaErrorKind,
    this.quotaFetchedAtUnixMs,
    required this.quotaCached,
    required this.quotaGroups,
    this.primaryMeter,
    required this.tokens1d,
    required this.tokens30d,
    required this.tokensAll,
    required this.cost1dUsd,
    required this.cost30dUsd,
    required this.costAllUsd,
    required this.cacheSavings30dUsd,
    required this.calls1d,
    required this.calls30d,
    required this.unpricedCalls30d,
    required this.dailyCostBars,
    required this.heatmap,
    required this.weeklySeries,
    required this.cumulativeSeries,
  });

  final String id;
  final String displayName;
  final String driver;
  final String brandKey;
  final String family;
  final bool enabled;
  final bool active;
  final bool loggedIn;
  final String readiness;
  final String authSource;
  final String defaultModel;
  final String? endpoint;
  final String webUrl;
  final String? plan;
  final String? creditsBalance;
  final bool creditsUnlimited;
  final int creditsMilli;
  final int? resetCredits;
  final bool quotaBlocked;
  final String? quotaNote;
  final String? quotaError;
  final String? quotaErrorKind;
  final int? quotaFetchedAtUnixMs;
  final bool quotaCached;
  final List<SidebarQuotaGroup> quotaGroups;
  final SidebarQuotaMeter? primaryMeter;
  final int tokens1d;
  final int tokens30d;
  final int tokensAll;
  final double cost1dUsd;
  final double cost30dUsd;
  final double costAllUsd;
  final double cacheSavings30dUsd;
  final int calls1d;
  final int calls30d;
  final int unpricedCalls30d;
  final List<SidebarDayPoint> dailyCostBars;
  final List<SidebarHeatmapCell> heatmap;
  final List<SidebarWeekPoint> weeklySeries;
  final List<SidebarCumulativePoint> cumulativeSeries;

  List<SidebarQuotaMeter> get allMeters => [
        for (final g in quotaGroups) ...g.meters,
      ];

  factory SidebarInstance.fromJson(Map<String, dynamic> json) {
    return SidebarInstance(
      id: (json['id'] as String?) ?? '',
      displayName: (json['display_name'] as String?) ?? '',
      driver: (json['driver'] as String?) ?? '',
      brandKey: (json['brand_key'] as String?) ?? 'liftgate',
      family: (json['family'] as String?) ?? '',
      enabled: (json['enabled'] as bool?) ?? false,
      active: (json['active'] as bool?) ?? false,
      loggedIn: (json['logged_in'] as bool?) ?? false,
      readiness: (json['readiness'] as String?) ?? 'unknown',
      authSource: (json['auth_source'] as String?) ?? '',
      defaultModel: (json['default_model'] as String?) ?? '',
      endpoint: json['endpoint'] as String?,
      webUrl: (json['web_url'] as String?) ?? '',
      plan: json['plan'] as String?,
      creditsBalance: json['credits_balance'] as String?,
      creditsUnlimited: (json['credits_unlimited'] as bool?) ?? false,
      creditsMilli: (json['credits_milli'] as num?)?.toInt() ?? 0,
      resetCredits: (json['reset_credits'] as num?)?.toInt(),
      quotaBlocked: (json['quota_blocked'] as bool?) ?? false,
      quotaNote: json['quota_note'] as String?,
      quotaError: json['quota_error'] as String?,
      quotaErrorKind: json['quota_error_kind'] as String?,
      quotaFetchedAtUnixMs: (json['quota_fetched_at_unix_ms'] as num?)?.toInt(),
      quotaCached: (json['quota_cached'] as bool?) ?? false,
      quotaGroups: ((json['quota_groups'] as List<dynamic>?) ?? const [])
          .map((e) => SidebarQuotaGroup.fromJson(e as Map<String, dynamic>))
          .toList(growable: false),
      primaryMeter: json['primary_meter'] == null
          ? null
          : SidebarQuotaMeter.fromJson(json['primary_meter'] as Map<String, dynamic>),
      tokens1d: (json['tokens_1d'] as num?)?.toInt() ?? 0,
      tokens30d: (json['tokens_30d'] as num?)?.toInt() ?? 0,
      tokensAll: (json['tokens_all'] as num?)?.toInt() ?? 0,
      cost1dUsd: (json['cost_1d_usd'] as num?)?.toDouble() ?? 0,
      cost30dUsd: (json['cost_30d_usd'] as num?)?.toDouble() ?? 0,
      costAllUsd: (json['cost_all_usd'] as num?)?.toDouble() ?? 0,
      cacheSavings30dUsd: (json['cache_savings_30d_usd'] as num?)?.toDouble() ?? 0,
      calls1d: (json['calls_1d'] as num?)?.toInt() ?? 0,
      calls30d: (json['calls_30d'] as num?)?.toInt() ?? 0,
      unpricedCalls30d: (json['unpriced_calls_30d'] as num?)?.toInt() ?? 0,
      dailyCostBars: ((json['daily_cost_bars'] as List<dynamic>?) ?? const [])
          .map((e) => SidebarDayPoint.fromJson(e as Map<String, dynamic>))
          .toList(growable: false),
      heatmap: ((json['heatmap'] as List<dynamic>?) ?? const [])
          .map((e) => SidebarHeatmapCell.fromJson(e as Map<String, dynamic>))
          .toList(growable: false),
      weeklySeries: ((json['weekly_series'] as List<dynamic>?) ?? const [])
          .map((e) => SidebarWeekPoint.fromJson(e as Map<String, dynamic>))
          .toList(growable: false),
      cumulativeSeries: ((json['cumulative_series'] as List<dynamic>?) ?? const [])
          .map((e) => SidebarCumulativePoint.fromJson(e as Map<String, dynamic>))
          .toList(growable: false),
    );
  }
}

class SidebarQuotaGroup {
  const SidebarQuotaGroup({
    required this.id,
    required this.label,
    this.models,
    required this.meters,
  });

  final String id;
  final String label;
  final String? models;
  final List<SidebarQuotaMeter> meters;

  factory SidebarQuotaGroup.fromJson(Map<String, dynamic> json) {
    return SidebarQuotaGroup(
      id: (json['id'] as String?) ?? '',
      label: (json['label'] as String?) ?? '',
      models: json['models'] as String?,
      meters: ((json['meters'] as List<dynamic>?) ?? const [])
          .map((e) => SidebarQuotaMeter.fromJson(e as Map<String, dynamic>))
          .toList(growable: false),
    );
  }
}

class SidebarQuotaMeter {
  const SidebarQuotaMeter({
    required this.groupId,
    required this.groupLabel,
    required this.id,
    required this.label,
    this.windowMins,
    this.remainingPct,
    this.usedPct,
    this.resetsAtUnixMs,
    required this.status,
    this.note,
    this.windowUsd,
    this.remainingUsd,
    this.usedUsd,
    this.lastHourUsd,
    this.confidence,
  });

  final String groupId;
  final String groupLabel;
  final String id;
  final String label;
  final int? windowMins;
  final double? remainingPct;
  final double? usedPct;
  final int? resetsAtUnixMs;
  final String status;
  final String? note;
  final double? windowUsd;
  final double? remainingUsd;
  final double? usedUsd;
  final double? lastHourUsd;
  final String? confidence;

  String get uniqueKey => '$groupId::$id';

  factory SidebarQuotaMeter.fromJson(Map<String, dynamic> json) {
    return SidebarQuotaMeter(
      groupId: (json['group_id'] as String?) ?? '',
      groupLabel: (json['group_label'] as String?) ?? '',
      id: (json['id'] as String?) ?? '',
      label: (json['label'] as String?) ?? '',
      windowMins: (json['window_mins'] as num?)?.toInt(),
      remainingPct: (json['remaining_pct'] as num?)?.toDouble(),
      usedPct: (json['used_pct'] as num?)?.toDouble(),
      resetsAtUnixMs: (json['resets_at_unix_ms'] as num?)?.toInt(),
      status: (json['status'] as String?) ?? 'active',
      note: json['note'] as String?,
      windowUsd: (json['window_usd'] as num?)?.toDouble(),
      remainingUsd: (json['remaining_usd'] as num?)?.toDouble(),
      usedUsd: (json['used_usd'] as num?)?.toDouble(),
      lastHourUsd: (json['last_hour_usd'] as num?)?.toDouble(),
      confidence: json['confidence'] as String?,
    );
  }
}

class SidebarDayPoint {
  const SidebarDayPoint({
    required this.dateIso,
    required this.shortLabel,
    required this.costUsd,
    required this.tokens,
    required this.calls,
  });

  final String dateIso;
  final String shortLabel;
  final double costUsd;
  final int tokens;
  final int calls;

  factory SidebarDayPoint.fromJson(Map<String, dynamic> json) {
    return SidebarDayPoint(
      dateIso: (json['date_iso'] as String?) ?? '',
      shortLabel: (json['short_label'] as String?) ?? '',
      costUsd: (json['cost_usd'] as num?)?.toDouble() ?? 0,
      tokens: (json['tokens'] as num?)?.toInt() ?? 0,
      calls: (json['calls'] as num?)?.toInt() ?? 0,
    );
  }
}

class SidebarHeatmapCell {
  const SidebarHeatmapCell({
    required this.dateIso,
    required this.month,
    required this.day,
    required this.weekday,
    required this.tokens,
    required this.costUsd,
    required this.calls,
    required this.level,
  });

  final String dateIso;
  final int month;
  final int day;
  final int weekday;
  final int tokens;
  final double costUsd;
  final int calls;
  final int level;

  factory SidebarHeatmapCell.fromJson(Map<String, dynamic> json) {
    return SidebarHeatmapCell(
      dateIso: (json['date_iso'] as String?) ?? '',
      month: (json['month'] as num?)?.toInt() ?? 1,
      day: (json['day'] as num?)?.toInt() ?? 1,
      weekday: (json['weekday'] as num?)?.toInt() ?? 0,
      tokens: (json['tokens'] as num?)?.toInt() ?? 0,
      costUsd: (json['cost_usd'] as num?)?.toDouble() ?? 0,
      calls: (json['calls'] as num?)?.toInt() ?? 0,
      level: (json['level'] as num?)?.toInt() ?? 0,
    );
  }
}

class SidebarWeekPoint {
  const SidebarWeekPoint({
    required this.weekStartIso,
    required this.label,
    required this.tokens,
    required this.costUsd,
    required this.calls,
  });

  final String weekStartIso;
  final String label;
  final int tokens;
  final double costUsd;
  final int calls;

  factory SidebarWeekPoint.fromJson(Map<String, dynamic> json) {
    return SidebarWeekPoint(
      weekStartIso: (json['week_start_iso'] as String?) ?? '',
      label: (json['label'] as String?) ?? '',
      tokens: (json['tokens'] as num?)?.toInt() ?? 0,
      costUsd: (json['cost_usd'] as num?)?.toDouble() ?? 0,
      calls: (json['calls'] as num?)?.toInt() ?? 0,
    );
  }
}

class SidebarCumulativePoint {
  const SidebarCumulativePoint({
    required this.dateIso,
    required this.shortLabel,
    required this.cumulativeTokens,
    required this.cumulativeCostUsd,
  });

  final String dateIso;
  final String shortLabel;
  final int cumulativeTokens;
  final double cumulativeCostUsd;

  factory SidebarCumulativePoint.fromJson(Map<String, dynamic> json) {
    return SidebarCumulativePoint(
      dateIso: (json['date_iso'] as String?) ?? '',
      shortLabel: (json['short_label'] as String?) ?? '',
      cumulativeTokens: (json['cumulative_tokens'] as num?)?.toInt() ?? 0,
      cumulativeCostUsd: (json['cumulative_cost_usd'] as num?)?.toDouble() ?? 0,
    );
  }
}

String formatCompactTokens(int tokens) {
  if (tokens >= 1000000000) {
    return '${(tokens / 1000000000).toStringAsFixed(1)}B';
  }
  if (tokens >= 1000000) {
    return '${(tokens / 1000000).toStringAsFixed(1)}M';
  }
  if (tokens >= 1000) {
    return '${(tokens / 1000).toStringAsFixed(1)}K';
  }
  return '$tokens';
}

String formatUsd(double usd, {bool compactLarge = false}) {
  if (!usd.isFinite || usd <= 0) return '\$0';
  if (compactLarge && usd >= 100) {
    final rounded = usd.round();
    final str = rounded.toString();
    final buf = StringBuffer();
    for (var i = 0; i < str.length; i++) {
      if (i > 0 && (str.length - i) % 3 == 0) buf.write(',');
      buf.write(str[i]);
    }
    return '\$$buf';
  }
  if (usd >= 0.01) return '\$${usd.toStringAsFixed(2)}';
  return '<\$0.01';
}

String formatResetCountdown(
  int? resetsAtUnixMs, {
  required bool zh,
  bool compact = false,
  int? nowMs,
}) {
  if (resetsAtUnixMs == null || resetsAtUnixMs <= 0) return '';
  final now = nowMs ?? DateTime.now().millisecondsSinceEpoch;
  final diffMs = resetsAtUnixMs - now;
  if (diffMs <= 0) return zh ? '即将重置' : 'Resetting';

  final totalMins = (diffMs / 60000).ceil();
  final days = totalMins ~/ (24 * 60);
  final hours = (totalMins % (24 * 60)) ~/ 60;
  final mins = totalMins % 60;

  if (days > 0) {
    if (compact || hours == 0) {
      return zh ? '$days天重置' : '${days}d reset';
    }
    return zh ? '$days天$hours时重置' : '${days}d ${hours}h reset';
  }
  if (hours > 0) {
    if (compact || mins == 0) {
      return zh ? '$hours时重置' : '${hours}h reset';
    }
    return zh ? '$hours时$mins分重置' : '${hours}h ${mins}m reset';
  }
  return zh ? '$mins分重置' : '${mins}m reset';
}

String formatClockHm(int unixMs) {
  if (unixMs <= 0) return '--:--';
  final dt = DateTime.fromMillisecondsSinceEpoch(unixMs).toLocal();
  final h = dt.hour.toString().padLeft(2, '0');
  final m = dt.minute.toString().padLeft(2, '0');
  return '$h:$m';
}

String shortMeterTitle(SidebarPillQuota quota, {required bool zh}) {
  final mins = quota.windowMins;
  if (mins != null && mins >= 7 * 1440) {
    return zh ? '周额度' : 'Weekly';
  }
  if (mins != null && mins >= 1440) {
    final d = mins ~/ 1440;
    return zh ? '$d天额度' : '${d}d';
  }
  if (mins != null && mins >= 60 && mins % 60 == 0) {
    final h = mins ~/ 60;
    return zh ? '${h}h额度' : '${h}h';
  }
  final raw = quota.meterLabel.trim();
  if (raw.isNotEmpty && !_isGenericQuotaLabel(raw)) {
    return raw.length > 8 ? raw.substring(0, 8) : raw;
  }
  return zh ? '额度' : 'Quota';
}

final RegExp _genericWindowLabelRe = RegExp(
  r'^(每周额度|配额状态|额度|weekly\s*quota|weekly|plan\s*quota|quota|\d+(天|小时|分钟)额度|\d+[dhm]\s*quota)$',
  caseSensitive: false,
);

bool _isGenericQuotaLabel(String raw) => _genericWindowLabelRe.hasMatch(raw.trim());

/// Formats a quota meter title in Chinese or English while preserving provider-specific
/// model/pool names (such as `Claude Opus` or `Flash`).
String localizedMeterLabel(SidebarQuotaMeter? meter, {required bool zh}) {
  if (meter == null) return zh ? '配额状态' : 'Plan Quota';
  final raw = meter.label.trim();
  if (raw.isNotEmpty && !_isGenericQuotaLabel(raw)) {
    return raw;
  }
  final mins = meter.windowMins;
  if (mins != null && mins >= 7 * 1440) {
    return zh ? '每周额度' : 'Weekly Quota';
  }
  if (mins != null && mins >= 1440) {
    return zh ? '${mins ~/ 1440}天额度' : '${mins ~/ 1440}d Quota';
  }
  if (mins != null && mins >= 60 && mins % 60 == 0) {
    return zh ? '${mins ~/ 60}小时额度' : '${mins ~/ 60}h Quota';
  }
  if (mins != null && mins > 0) {
    return zh ? '$mins分钟额度' : '${mins}m Quota';
  }
  if (raw.toLowerCase() == 'weekly' ||
      raw.toLowerCase() == 'weekly quota' ||
      raw == '每周额度') {
    return zh ? '每周额度' : 'Weekly Quota';
  }
  return zh ? '配额状态' : 'Plan Quota';
}

/// Localized human-friendly status for Liftgate provider readiness values.
String localizedReadiness(String readiness, {required bool zh}) {
  switch (readiness.trim().toLowerCase()) {
    case 'ready':
      return zh ? '已登录' : 'Ready';
    case 'missing_credentials':
      return zh ? '未登录' : 'Sign in needed';
    case 'disabled':
      return zh ? '已停用' : 'Disabled';
    default:
      return zh ? '未就绪' : 'Unavailable';
  }
}
