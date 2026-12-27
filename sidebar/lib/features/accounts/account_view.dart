import 'package:material_ui/material_ui.dart';

import '../../theme/desktop_theme.dart';
import '../../ui/panel_button.dart';
import '../../ui/panel_row.dart';
import '../gateway/format.dart';
import '../gateway/snapshot.dart';
import '../usage/usage_view.dart';

import 'quota_bar.dart';

class ProviderDetailView extends StatelessWidget {
  const ProviderDetailView({
    super.key,
    required this.zh,
    required this.onUsage,
    required this.onOpen,
    required this.onSetDefault,
    required this.instance,
  });
  final bool zh;
  final VoidCallback onUsage, onOpen;
  final VoidCallback? onSetDefault;
  final SidebarInstance instance;
  @override
  Widget build(BuildContext context) {
    final a = instance;

    final meters = a.allMeters.isNotEmpty ? a.allMeters : [?a.primaryMeter];
    final plan = a.plan?.trim() ?? '';
    final balance = a.creditsBalance?.trim() ?? '';
    final message = accountStatus(a, zh: zh);
    final grouped = meters.map((m) => m.groupId).toSet().length > 1;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Padding(
          padding: const EdgeInsets.only(left: 10, right: 2, bottom: 6),
          child: Row(
            spacing: 6,
            children: [
              Expanded(
                child: Text(
                  [
                    if (plan.isNotEmpty) plan,
                    if (a.active) zh ? '默认账号' : 'Default',
                    ?message,
                  ].join(' · '),
                  maxLines: 2,
                  overflow: TextOverflow.ellipsis,
                  style: context.caption.copyWith(
                    color: message != null ? context.warning : null,
                  ),
                ),
              ),
              if (!a.active && a.loggedIn)
                PanelButton(
                  onTap: onSetDefault,
                  child: Text(
                    onSetDefault == null
                        ? (zh ? '切换中…' : 'Switching…')
                        : (zh ? '设为默认' : 'Set default'),
                    style: context.caption.copyWith(
                      color: context.colors.primary,
                    ),
                  ),
                ),
              Command(
                SymbolIcon.web,
                zh ? '在控制台打开' : 'Open in dashboard',
                onOpen,
              ),
            ],
          ),
        ),
        UsageSummary(usage: a, zh: zh, onOpen: onUsage),
        if (meters.isNotEmpty)
          SectionLabel(
            zh ? '配额窗口' : 'Quota windows',
            trailing: zh ? '剩余' : 'Remaining',
          ),
        for (final meter in meters)
          _QuotaWindow(
            meter: meter,
            zh: zh,
            blocked: a.quotaBlocked,
            grouped: grouped,
          ),
        if (meters.isEmpty && message == null)
          Padding(
            padding: const EdgeInsets.all(10),
            child: Text(
              zh ? '此账号暂无配额数据' : 'No quota data for this account',
              style: context.caption,
            ),
          ),
        const SizedBox(height: 10),
        const Divider(),
        const SizedBox(height: 6),
        if (a.defaultModel.isNotEmpty)
          ValueRow(zh ? '默认模型' : 'Default model', a.defaultModel),
        if (a.creditsUnlimited || balance.isNotEmpty)
          ValueRow(
            zh ? '剩余点数' : 'Credits left',
            a.creditsUnlimited ? '∞' : balance,
          )
        else if (a.creditsMilli > 0)
          ValueRow(
            zh ? '已用点数' : 'Credits used',
            (a.creditsMilli / 1000).toStringAsFixed(1),
          ),
        if (a.resetCredits case final count?)
          ValueRow(zh ? '重置次数' : 'Reset credits', count.toString()),
      ],
    );
  }
}

class _QuotaWindow extends StatelessWidget {
  const _QuotaWindow({
    required this.meter,
    required this.zh,
    required this.blocked,
    required this.grouped,
  });
  final SidebarQuotaMeter meter;
  final bool zh, blocked, grouped;
  @override
  Widget build(BuildContext context) {
    final label = localizedMeterLabel(meter, zh: zh);
    final group = meter.groupLabel;
    final reset = formatResetCountdown(meter.resetsAtUnixMs, zh: zh);
    final pct = meter.remainingPct;
    final color = context.meterColor(pct, blocked: blocked);
    final price = meter.windowUsd;
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 6,
        children: [
          Row(
            spacing: 6,
            children: [
              Expanded(
                child: Text(
                  grouped && group.isNotEmpty && group != label
                      ? '$group · $label'
                      : label,
                  style: context.body.copyWith(fontWeight: FontWeight.w500),
                ),
              ),
              if (reset.isNotEmpty)
                Expanded(
                  child: Text(
                    reset,
                    style: context.caption,
                    textAlign: TextAlign.right,
                  ),
                ),
              Text(
                pct == null ? '—' : '${pct.round()}%',
                style: context.body.copyWith(
                  fontWeight: FontWeight.w600,
                  fontFeatures: tabularDigits,
                  color: blocked || (pct != null && pct <= 40) ? color : null,
                ),
              ),
            ],
          ),
          if (pct != null) QuotaBar(remaining: pct, color: color),
          if (price != null && meter.remainingUsd != null)
            Text(
              '${formatUsd(meter.remainingUsd)} / ${formatUsd(price)}',
              style: context.caption,
            ),
        ],
      ),
    );
  }
}
