import 'package:material_ui/material_ui.dart';

import '../../theme/brand_icons.dart';
import '../../theme/desktop_theme.dart';
import '../../ui/panel_button.dart';
import '../../ui/panel_row.dart';
import '../gateway/format.dart';
import '../gateway/snapshot.dart';
import '../usage/usage_view.dart';

import 'quota_bar.dart';

class OverviewView extends StatelessWidget {
  const OverviewView({
    super.key,
    required this.zh,
    required this.showOffline,
    required this.onUsage,
    required this.onManage,
    required this.onSelect,
    required this.snapshot,
  });
  final bool zh, showOffline;
  final VoidCallback onUsage, onManage;
  final ValueChanged<String> onSelect;
  final SidebarSnapshot snapshot;

  @override
  Widget build(BuildContext context) {
    final accounts = snapshot.instances.where(
      (a) => showOffline || a.loggedIn || a.active,
    );
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        UsageSummary(usage: snapshot.overview, zh: zh, onOpen: onUsage),
        SectionLabel(
          zh ? '账号' : 'Accounts',
          trailing: accounts.isEmpty
              ? null
              : zh
              ? '剩余额度'
              : 'Quota left',
        ),
        if (accounts.isEmpty)
          Padding(
            padding: const EdgeInsets.symmetric(vertical: 36),
            child: Column(
              spacing: 10,
              children: [
                Text(
                  zh ? '暂无可用账号' : 'No accounts to show',
                  style: context.caption,
                ),
                PanelButton(
                  emphasized: true,
                  onTap: onManage,
                  child: Text(zh ? '管理账号' : 'Manage accounts'),
                ),
              ],
            ),
          )
        else
          for (final account in accounts)
            _AccountRow(
              account: account,
              zh: zh,
              onTap: () => onSelect(account.id),
            ),
      ],
    );
  }
}

class _AccountRow extends StatelessWidget {
  const _AccountRow({
    required this.account,
    required this.zh,
    required this.onTap,
  });
  final SidebarInstance account;
  final bool zh;
  final VoidCallback onTap;
  @override
  Widget build(BuildContext context) {
    final a = account;
    final meter = a.primaryMeter ?? a.allMeters.firstOrNull;
    final value = meter?.remainingPct;
    final reset = formatResetCountdown(
      meter?.resetsAtUnixMs,
      zh: zh,
      compact: true,
    );
    final plan = a.plan?.trim() ?? '';
    final status = accountStatus(a, zh: zh);
    final caption =
        status ??
        [
          if (plan.isNotEmpty && meter == null) plan,
          if (meter != null) localizedMeterLabel(meter, zh: zh),
          if (reset.isNotEmpty) reset,
          if (plan.isEmpty && meter == null) a.defaultModel,
        ].where((v) => v.isNotEmpty).join(' · ');
    final color = context.meterColor(value, blocked: a.quotaBlocked);
    return PanelRow(
      title: a.displayName,
      subtitle: caption,
      warning: status != null,
      leading: BrandIcon(brandKey: a.brandKey, size: 22),
      onTap: onTap,
      tooltip: [
        a.displayName,
        if (plan.isNotEmpty && meter != null) plan,
        if (a.active) zh ? '默认账号' : 'Default',
        if (caption.isNotEmpty) caption,
      ].join(' · '),
      badge: a.active
          ? Semantics(
              label: zh ? '默认账号' : 'Default account',
              child: SymbolIcon.check.icon(
                context,
                size: 13,
                color: context.colors.primary,
              ),
            )
          : null,
      trailing: Row(
        mainAxisSize: MainAxisSize.min,
        spacing: 10,
        children: [
          SizedBox(
            width: 76,
            child: value == null
                ? Text('—', textAlign: TextAlign.end, style: context.caption)
                : Column(
                    crossAxisAlignment: CrossAxisAlignment.end,
                    spacing: 5,
                    children: [
                      Text(
                        '${value.round()}%',
                        style: context.body.copyWith(
                          fontFeatures: tabularDigits,
                          fontWeight: FontWeight.w500,
                          color: a.quotaBlocked || value <= 40 ? color : null,
                        ),
                      ),
                      QuotaBar(remaining: value, color: color),
                    ],
                  ),
          ),
          SymbolIcon.next.icon(context, size: 12),
        ],
      ),
    );
  }
}
