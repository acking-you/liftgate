import 'dart:math' as math;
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
    if (normalized.isEmpty || normalized == 'auto' || normalized == 'system') {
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
    this.initialEdge,
    this.initialLocale,
    this.startExpanded = false,
  });

  final String? stateDir;
  final String? listen;
  final String? remote;
  final DockPlacement? initialEdge;
  final SidebarLocale? initialLocale;
  final bool startExpanded;

  factory SidebarLaunchConfig.fromArgs(List<String> args) {
    final values = <String, String>{};
    for (var i = 0; i < args.length; i++) {
      final option = args[i];
      if (!option.startsWith('--')) continue;
      final eq = option.indexOf('=');
      if (eq >= 0) {
        values[option.substring(2, eq)] = option.substring(eq + 1);
      } else if (i + 1 < args.length && !args[i + 1].startsWith('--')) {
        values[option.substring(2)] = args[++i];
      }
    }
    final lang =
        values['lang'] ??
        values['locale'] ??
        Platform.environment['LIFTGATE_LANG'];
    final edge = values['edge'];
    return SidebarLaunchConfig(
      stateDir: values['state-dir'] ?? Platform.environment['LIFTGATE_HOME'],
      listen: values['listen'] ?? values['port'],
      remote: values['remote'],
      initialEdge: edge == null ? null : DockPlacement.fromWire(edge),
      initialLocale: lang == null ? null : SidebarLocale.fromWire(lang),
      startExpanded: args.contains('--expanded'),
    );
  }

  Directory get sidebarDirectory {
    final home =
        Platform.environment[Platform.isWindows ? 'USERPROFILE' : 'HOME'];
    if (stateDir == null && home == null) throw StateError('Missing user home');
    return Directory('${stateDir ?? '$home/.liftgate'}/sidebar');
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
    this.showOfflineInstances = false,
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
      targetOverride: clearTargetOverride
          ? null
          : (targetOverride ?? this.targetOverride),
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
      showOfflineInstances: (json['show_offline_instances'] as bool?) ?? false,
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

typedef JsonMap = Map<String, dynamic>;

List<T> _items<T>(dynamic value, T Function(JsonMap) decode) =>
    (value as List? ?? const [])
        .cast<JsonMap>()
        .map(decode)
        .toList(growable: false);

class SidebarSnapshot {
  SidebarSnapshot.fromJson(JsonMap json)
    : generatedAtUnixMs = json['generated_at_unix_ms'] as int,
      gateway = SidebarGatewayInfo.fromJson(json['gateway'] as JsonMap),
      overview = SidebarOverview.fromJson(json['overview'] as JsonMap),
      webLinks = _items(json['web_links'], SidebarWebLink.fromJson),
      instances = _items(json['instances'], SidebarInstance.fromJson);

  final int generatedAtUnixMs;
  final SidebarGatewayInfo gateway;
  final SidebarOverview overview;
  final List<SidebarWebLink> webLinks;
  final List<SidebarInstance> instances;
}

class SidebarGatewayInfo {
  SidebarGatewayInfo.fromJson(JsonMap json)
    : connected = json['connected'] == true,
      starting = json['starting'] == true,
      mode = json['mode'] as String,
      targetName = json['target_name'] as String,
      baseUrl = json['base_url'] as String,
      error = json['error'] as String?,
      availableTargets = _items(
        json['available_targets'],
        SidebarTargetOption.fromJson,
      );

  final bool connected;
  final bool starting;
  final String mode;
  final String targetName;
  final String baseUrl;
  final String? error;
  final List<SidebarTargetOption> availableTargets;
  bool get canStart =>
      mode == 'local' && !connected && !starting && error != 'access_denied';
}

class SidebarTargetOption {
  SidebarTargetOption.fromJson(JsonMap json)
    : id = json['id'] as String,
      label = json['label'] as String,
      address = json['address'] as String,
      isRemote = json['is_remote'] == true,
      selected = json['selected'] == true;

  final String id;
  final String label;
  final String address;
  final bool isRemote;
  final bool selected;
}

class SidebarWebLink {
  SidebarWebLink.fromJson(JsonMap json)
    : id = json['id'] as String,
      labelZh = json['label_zh'] as String,
      labelEn = json['label_en'] as String,
      route = json['route'] as String;

  final String id;
  final String labelZh;
  final String labelEn;
  final String route;

  String label({required bool zh}) => zh ? labelZh : labelEn;
}

class SidebarOverview extends SidebarUsage {
  SidebarOverview.fromJson(super.json)
    : loggedInCount = json['logged_in_count'] as int,
      totalCount = json['total_count'] as int,
      primaryQuota = json['primary_quota'] == null
          ? null
          : SidebarPillQuota.fromJson(json['primary_quota'] as JsonMap),
      super.fromJson();

  final int loggedInCount;
  final int totalCount;
  final SidebarPillQuota? primaryQuota;
}

class SidebarPillQuota {
  SidebarPillQuota.fromJson(JsonMap json)
    : displayName = json['display_name'] as String,
      brandKey = json['brand_key'] as String,
      meterLabel = json['meter_label'] as String,
      windowMins = json['window_mins'] as int?,
      remainingPct = (json['remaining_pct'] as num).toDouble(),
      resetsAtUnixMs = json['resets_at_unix_ms'] as int?;

  final String displayName;
  final String brandKey;
  final String meterLabel;
  final int? windowMins;
  final double remainingPct;
  final int? resetsAtUnixMs;
}

class SidebarInstance extends SidebarUsage {
  SidebarInstance.fromJson(super.json)
    : id = json['id'] as String,
      displayName = json['display_name'] as String,
      driver = json['driver'] as String,
      brandKey = json['brand_key'] as String,
      enabled = json['enabled'] == true,
      active = json['active'] == true,
      loggedIn = json['logged_in'] == true,
      readiness = json['readiness'] as String,
      defaultModel = json['default_model'] as String,
      plan = json['plan'] as String?,
      creditsBalance = json['credits_balance'] as String?,
      creditsUnlimited = json['credits_unlimited'] == true,
      creditsMilli = json['credits_milli'] as int? ?? 0,
      resetCredits = json['reset_credits'] as int?,
      quotaBlocked = json['quota_blocked'] == true,
      quotaError = json['quota_error'] as String?,
      quotaErrorKind = json['quota_error_kind'] as String?,
      allMeters = [
        for (final group
            in (json['quota_groups'] as List? ?? const []).cast<JsonMap>())
          ..._items(group['meters'], SidebarQuotaMeter.fromJson),
      ],
      primaryMeter = json['primary_meter'] == null
          ? null
          : SidebarQuotaMeter.fromJson(json['primary_meter'] as JsonMap),
      super.fromJson();

  final String id;
  final String displayName;
  final String driver;
  final String brandKey;
  final bool enabled;
  final bool active;
  final bool loggedIn;
  final String readiness;
  final String defaultModel;
  final String? plan;
  final String? creditsBalance;
  final bool creditsUnlimited;
  final int creditsMilli;
  final int? resetCredits;
  final bool quotaBlocked;
  final String? quotaError;
  final String? quotaErrorKind;
  final List<SidebarQuotaMeter> allMeters;
  final SidebarQuotaMeter? primaryMeter;
}

class SidebarQuotaMeter {
  SidebarQuotaMeter.fromJson(JsonMap json)
    : groupId = json['group_id'] as String,
      groupLabel = json['group_label'] as String,
      id = json['id'] as String,
      label = json['label'] as String,
      windowMins = json['window_mins'] as int?,
      remainingPct = (json['remaining_pct'] as num?)?.toDouble(),
      usedPct = (json['used_pct'] as num?)?.toDouble(),
      resetsAtUnixMs = json['resets_at_unix_ms'] as int?,
      windowUsd = (json['window_usd'] as num?)?.toDouble(),
      remainingUsd = (json['remaining_usd'] as num?)?.toDouble();

  final String groupId;
  final String groupLabel;
  final String id;
  final String label;
  final int? windowMins;
  final double? remainingPct;
  final double? usedPct;
  final int? resetsAtUnixMs;
  final double? windowUsd;
  final double? remainingUsd;

  String get uniqueKey => '$groupId::$id';
}

/// A missing period is distinct from zero. Only expand the chart for the
/// account on screen. UTC here represents a calendar date, not a local instant.
class SidebarUsage {
  SidebarUsage.fromJson(JsonMap json)
    : tokens1d = json['tokens_1d'] as int?,
      tokens30d = json['tokens_30d'] as int?,
      tokensAll = json['tokens_all'] as int?,
      cost1dUsd = (json['cost_1d_usd'] as num?)?.toDouble(),
      cost30dUsd = (json['cost_30d_usd'] as num?)?.toDouble(),
      cacheSavings30dUsd =
          (json['cache_savings_30d_usd'] as num?)?.toDouble() ?? 0,
      calls30d = json['calls_30d'] as int?,
      _firstDay = json['first_day'] as String?,
      _count = (json['day_count'] as int? ?? 0).clamp(0, 182),
      _days = json['days'] as JsonMap? ?? const {};

  final int? tokens1d;
  final int? tokens30d;
  final int? tokensAll;
  final double? cost1dUsd;
  final double? cost30dUsd;
  final double cacheSavings30dUsd;
  final int? calls30d;
  final String? _firstDay;
  final int _count;
  final JsonMap _days;
  bool get hasSeries => tokens30d != null;

  late final List<SidebarDayPoint> heatmap = _buildDays();
  late final List<SidebarDayPoint> dailyCostBars = heatmap.sublist(
    math.max(0, heatmap.length - 21),
  );
  late final List<SidebarDayPoint> weeklySeries = _rollup(weekly: true);
  late final List<SidebarDayPoint> cumulativeSeries = _rollup(weekly: false);

  List<SidebarDayPoint> _buildDays() {
    if (_firstDay == null) return const [];
    final start = DateTime.parse('${_firstDay}T00:00:00Z');
    final max = _days.values.fold<int>(
      0,
      (prev, d) => math.max(prev, d['tokens'] as int),
    );
    return List.generate(_count, (i) {
      final day = _days['$i'] as JsonMap?;
      final value = day?['tokens'] as int? ?? 0;
      final level = value == 0
          ? 0
          : (math.log(value + 1) / math.log(max + 1) * 4).ceil();
      return SidebarDayPoint(
        start.add(Duration(days: i)),
        value,
        (day?['cost_usd'] as num?)?.toDouble() ?? 0,
        level,
      );
    }, growable: false);
  }

  List<SidebarDayPoint> _rollup({required bool weekly}) {
    final result = <SidebarDayPoint>[];
    var tokens = 0;
    var cost = 0.0;
    for (var i = 0; i < heatmap.length; i++) {
      final day = heatmap[i];
      tokens += day.tokens;
      cost += day.costUsd;
      if (!weekly || i % 7 == 6 || i == heatmap.length - 1) {
        final date = weekly ? heatmap[i - i % 7].date : day.date;
        result.add(SidebarDayPoint(date, tokens, cost, 0));
        if (weekly) {
          tokens = 0;
          cost = 0;
        }
      }
    }
    return result;
  }
}

class SidebarDayPoint {
  const SidebarDayPoint(this.date, this.tokens, this.costUsd, this.level);
  final DateTime date;
  final int tokens;
  final double costUsd;
  final int level;

  int get month => date.month;
  String get dateIso => date.toIso8601String().substring(0, 10);
  String get shortLabel => '${date.month}/${date.day}';
}

String formatCompactTokens(int? tokens) {
  if (tokens == null) return "—";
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

String formatUsd(double? usd, {bool compactLarge = false}) {
  if (usd == null) return "—";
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

bool _isGenericQuotaLabel(String raw) =>
    _genericWindowLabelRe.hasMatch(raw.trim());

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
      return zh ? '待验证' : 'Unverified';
    case 'missing_credentials':
      return zh ? '未登录' : 'Sign in needed';
    case 'disabled':
      return zh ? '已停用' : 'Disabled';
    default:
      return zh ? '未就绪' : 'Unavailable';
  }
}
