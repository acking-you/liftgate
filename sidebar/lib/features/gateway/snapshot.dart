import 'dart:math' as math;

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
      version = json['gateway_version'] as String?,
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
  final String? version;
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
      blocked = json['blocked'] == true,
      windowMins = json['window_mins'] as int?,
      remainingPct = (json['remaining_pct'] as num).toDouble(),
      resetsAtUnixMs = json['resets_at_unix_ms'] as int?;

  final String displayName;
  final String brandKey;
  final String meterLabel;
  final bool blocked;
  final int? windowMins;
  final double remainingPct;
  final int? resetsAtUnixMs;
}

class SidebarInstance extends SidebarUsage {
  SidebarInstance.fromJson(super.json)
    : id = json['id'] as String,
      displayName = json['display_name'] as String,
      brandKey = json['brand_key'] as String,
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
  final String brandKey;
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
  final String? quotaErrorKind;
  String? quotaMessage(bool zh) => switch (quotaErrorKind) {
    null || 'unsupported' => null,
    'not_installed' => zh ? '尚未安装客户端' : 'CLI not installed',
    'signed_out' => zh ? '需要重新登录' : 'Sign in required',
    'timeout' => zh ? '配额请求超时' : 'Quota request timed out',
    _ => zh ? '暂时无法获取配额' : 'Quota unavailable',
  };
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
      resetsAtUnixMs = json['resets_at_unix_ms'] as int?,
      windowUsd = (json['window_usd'] as num?)?.toDouble(),
      remainingUsd = (json['remaining_usd'] as num?)?.toDouble();

  final String groupId;
  final String groupLabel;
  final String id;
  final String label;
  final int? windowMins;
  final double? remainingPct;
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
      unpricedCalls30d = json['unpriced_calls_30d'] as int? ?? 0,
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
  final int unpricedCalls30d;
  final String? _firstDay;
  final int _count;
  final JsonMap _days;
  bool get hasSeries => tokens30d != null;

  late final List<SidebarDayPoint> heatmap = _buildDays();
  late final List<SidebarDayPoint> dailyCostBars = heatmap.sublist(
    math.max(0, heatmap.length - 30),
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
      final level = value == 0 ? 0 : (math.sqrt(value / max) * 4).ceil();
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
