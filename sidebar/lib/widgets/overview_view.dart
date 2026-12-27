import 'package:material_ui/material_ui.dart';

import '../models/sidebar_models.dart';
import '../state/sidebar_controller.dart';
import '../theme/brand_icons.dart';
import '../theme/desktop_theme.dart';
import 'panel_button.dart';
import 'usage_section.dart';

class OverviewView extends StatelessWidget {
  const OverviewView({
    super.key,
    required this.controller,
    required this.snapshot,
  });
  final SidebarController controller;
  final SidebarSnapshot snapshot;

  @override
  Widget build(BuildContext context) {
    final zh = controller.zh;
    final accounts = controller.visibleInstances;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        UsageSummary(usage: snapshot.overview, controller: controller),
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
                  selected: true,
                  onTap: () => controller.openWebRoute('/providers'),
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
              onTap: () => controller.selectInstance(account.id),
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
    final status = !a.loggedIn
        ? localizedReadiness(a.readiness, zh: zh)
        : a.quotaBlocked
        ? (zh ? '额度已用尽' : 'Quota exhausted')
        : a.quotaMessage(zh);
    final caption =
        status ??
        [
          if (plan.isNotEmpty && meter == null) plan,
          if (meter != null) localizedMeterLabel(meter, zh: zh),
          if (reset.isNotEmpty) reset,
          if (plan.isEmpty && meter == null) a.defaultModel,
        ].where((v) => v.isNotEmpty).join(' · ');
    final color = context.meterColor(value, blocked: a.quotaBlocked);
    return PanelButton(
      padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 9),
      onTap: onTap,
      tooltip: [
        a.displayName,
        if (plan.isNotEmpty && meter != null) plan,
        if (a.active) zh ? '默认账号' : 'Default',
        if (caption.isNotEmpty) caption,
      ].join(' · '),
      child: Row(
        spacing: 11,
        children: [
          BrandIcon(brandKey: a.brandKey, size: 22),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              spacing: 2,
              children: [
                Row(
                  spacing: 5,
                  children: [
                    Flexible(
                      child: Text(
                        a.displayName,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: context.body.copyWith(
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                    ),
                    if (a.active)
                      Semantics(
                        label: zh ? '默认账号' : 'Default account',
                        child: SymbolIcon.check.icon(
                          context,
                          size: 13,
                          color: context.colors.primary,
                        ),
                      ),
                  ],
                ),
                if (caption.isNotEmpty)
                  Text(
                    caption,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: status == null
                        ? context.caption
                        : context.caption.copyWith(color: context.warning),
                  ),
              ],
            ),
          ),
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
