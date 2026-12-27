import 'snapshot.dart';

String? accountStatus(SidebarInstance account, {required bool zh}) {
  if (!account.loggedIn) return localizedReadiness(account.readiness, zh: zh);
  if (account.quotaBlocked) return zh ? '额度已用尽' : 'Quota exhausted';
  return account.quotaMessage(zh);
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
