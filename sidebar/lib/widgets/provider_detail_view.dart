import 'package:material_ui/material_ui.dart';

import '../models/sidebar_models.dart';
import '../state/sidebar_controller.dart';
import '../theme/brand_icons.dart';
import '../theme/obsidian_theme.dart';
import 'panel_button.dart';
import 'usage_section.dart';

/// Pixel-faithful obsidian HUD detail view for one Liftgate provider / account instance.
class ProviderDetailView extends StatelessWidget {
  const ProviderDetailView({
    super.key,
    required this.controller,
    required this.instance,
  });

  final SidebarController controller;
  final SidebarInstance instance;

  @override
  Widget build(BuildContext context) {
    final zh = controller.zh;
    final meter = controller.activeMeterFor(instance);
    final allMeters = instance.allMeters;

    return SingleChildScrollView(
      padding: const EdgeInsets.fromLTRB(18, 8, 18, 12),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: <Widget>[
          _buildInstanceHeader(zh),
          const SizedBox(height: 14),
          if (allMeters.length > 1) ...<Widget>[
            _buildMeterSwitcher(allMeters, meter, zh),
            const SizedBox(height: 10),
          ],
          _buildQuotaAndAccountSplit(zh, meter),
          const SizedBox(height: 18),
          UsageSection(usage: instance, controller: controller),
        ],
      ),
    );
  }

  Widget _buildInstanceHeader(bool zh) {
    final name = Row(
      children: [
        BrandIcon(brandKey: instance.brandKey, size: 16, withBadge: true),
        const SizedBox(width: 9),
        Expanded(
          child: Tooltip(
            message: instance.displayName,
            child: Text(
              instance.displayName,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: const TextStyle(
                color: ObsidianColors.textPrimary,
                fontSize: 16,
                fontWeight: FontWeight.w600,
              ),
            ),
          ),
        ),
        const SizedBox(width: 8),
        _statusDotPill(zh),
      ],
    );
    final actions = Wrap(
      spacing: 6,
      runSpacing: 6,
      children: [
        if (!instance.active &&
            instance.loggedIn &&
            controller.snapshot?.gateway.connected == true)
          PanelButton(
            onTap: () => controller.setActiveProvider(instance),
            child: Text(zh ? '设为默认' : 'Set Default'),
          ),
        PanelButton(
          onTap: () => controller.openWebRoute('/providers/${instance.id}'),
          child: const Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              Text('Web'),
              SizedBox(width: 4),
              Icon(Icons.open_in_new_rounded, size: 13),
            ],
          ),
        ),
      ],
    );
    return _split(name, actions, compactRight: true);
  }

  Widget _split(Widget left, Widget right, {bool compactRight = false}) =>
      LayoutBuilder(
        builder: (context, box) {
          if (box.maxWidth < 420 ||
              MediaQuery.textScalerOf(context).scale(12) > 16) {
            return Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [left, const SizedBox(height: 10), right],
            );
          }
          return Row(
            crossAxisAlignment: compactRight
                ? CrossAxisAlignment.center
                : CrossAxisAlignment.start,
            children: [
              Expanded(flex: 3, child: left),
              const SizedBox(width: 16),
              compactRight ? right : Expanded(flex: 2, child: right),
            ],
          );
        },
      );

  Widget _statusDotPill(bool zh) {
    final color = instance.active
        ? ObsidianColors.quotaHealthyStart
        : instance.loggedIn
        ? ObsidianColors.accentCyan
        : ObsidianColors.textMuted;
    final text = instance.active
        ? (zh ? '默认' : 'Active')
        : instance.loggedIn
        ? (zh ? '已登录' : 'Ready')
        : localizedReadiness(instance.readiness, zh: zh);
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 7, vertical: 2.5),
      decoration: BoxDecoration(
        color: color.withValues(alpha: 0.14),
        borderRadius: BorderRadius.circular(10),
        border: Border.all(color: color.withValues(alpha: 0.35), width: 0.7),
      ),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: <Widget>[
          Container(
            width: 5.5,
            height: 5.5,
            decoration: BoxDecoration(color: color, shape: BoxShape.circle),
          ),
          const SizedBox(width: 4.5),
          Text(
            text,
            style: TextStyle(
              color: color,
              fontSize: 10.5,
              fontWeight: FontWeight.w600,
            ),
          ),
        ],
      ),
    );
  }

  Widget _buildMeterSwitcher(
    List<SidebarQuotaMeter> meters,
    SidebarQuotaMeter? active,
    bool zh,
  ) {
    final multipleGroups = meters.any((m) => m.groupId != meters.first.groupId);
    return SingleChildScrollView(
      scrollDirection: Axis.horizontal,
      child: Row(
        spacing: 6,
        children: [
          for (final m in meters)
            Builder(
              builder: (context) {
                final label = localizedMeterLabel(m, zh: zh);
                final group =
                    multipleGroups &&
                        m.groupLabel.isNotEmpty &&
                        m.groupLabel.toLowerCase() != label.toLowerCase()
                    ? '${m.groupLabel} · '
                    : '';
                final pct = m.remainingPct;
                final title =
                    '$group$label${pct == null ? '' : ' ${pct.round()}%'}';
                return PanelButton(
                  onTap: () => controller.selectMeter(instance.id, m.uniqueKey),
                  selected: active?.uniqueKey == m.uniqueKey,
                  tooltip: title,
                  child: ConstrainedBox(
                    constraints: const BoxConstraints(maxWidth: 230),
                    child: Text(
                      title,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                    ),
                  ),
                );
              },
            ),
        ],
      ),
    );
  }

  Widget _buildQuotaAndAccountSplit(bool zh, SidebarQuotaMeter? meter) {
    final remaining = meter?.remainingPct;
    final color = ObsidianColors.quotaColorForRemaining(
      remaining,
      blocked: instance.quotaBlocked,
    );
    final reset = formatResetCountdown(meter?.resetsAtUnixMs, zh: zh);
    final window = meter?.windowUsd;
    final message = instance.quotaMessage(zh);
    const secondary = TextStyle(
      color: ObsidianColors.textSecondary,
      fontSize: 11.5,
      fontFeatures: tabularDigits,
    );
    final quota = Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Wrap(
          alignment: WrapAlignment.spaceBetween,
          spacing: 6,
          children: [
            Text(localizedMeterLabel(meter, zh: zh), style: secondary),
            if (reset.isNotEmpty) Text(reset, style: secondary),
          ],
        ),
        const SizedBox(height: 6),
        if (remaining != null) ...[
          Wrap(
            alignment: WrapAlignment.spaceBetween,
            crossAxisAlignment: WrapCrossAlignment.center,
            spacing: 6,
            children: [
              Text.rich(
                TextSpan(
                  style: secondary,
                  children: [
                    TextSpan(
                      text: '${remaining.round()}%',
                      style: TextStyle(
                        color: color,
                        fontSize: 28,
                        fontWeight: FontWeight.w700,
                      ),
                    ),
                    TextSpan(text: zh ? ' 剩余' : ' left'),
                  ],
                ),
              ),
              Text(
                zh
                    ? '已用 ${100 - remaining.round()}%'
                    : '${100 - remaining.round()}% used',
                style: secondary,
              ),
            ],
          ),
          const SizedBox(height: 8),
          QuotaBar(remaining: remaining, color: color, height: 8),
          if (window != null && window > 0) ...[
            const SizedBox(height: 6),
            Text(
              zh
                  ? '窗口估值 ${formatUsd(window)} · 剩余约 ${formatUsd(meter?.remainingUsd)}'
                  : 'Window ~${formatUsd(window)} · ${formatUsd(meter?.remainingUsd)} left',
              style: secondary,
            ),
          ],
        ] else if (message == null)
          Text(zh ? '暂无可用配额数据' : 'No quota data available', style: secondary),
        if (message != null)
          Text(
            message,
            style: secondary.copyWith(color: ObsidianColors.quotaWarn),
          ),
        const SizedBox(height: 16),
        UsageCounters(usage: instance, zh: zh),
      ],
    );
    return _split(quota, _AccountInfoCard(instance: instance, zh: zh));
  }
}

class _AccountInfoCard extends StatelessWidget {
  const _AccountInfoCard({required this.instance, required this.zh});
  final SidebarInstance instance;
  final bool zh;

  @override
  Widget build(BuildContext context) {
    final plan = instance.plan?.trim() ?? '';
    final title = plan.isEmpty ? instance.defaultModel : plan;
    final balance = instance.creditsBalance?.trim() ?? '';
    final spent =
        instance.creditsMilli > 0 &&
        balance.isEmpty &&
        !instance.creditsUnlimited;
    final credits = instance.creditsUnlimited
        ? '∞'
        : spent
        ? (instance.creditsMilli / 1000).toStringAsFixed(1)
        : balance.isEmpty
        ? '—'
        : balance;
    final resets = instance.resetCredits;
    const label = TextStyle(
      color: ObsidianColors.textSecondary,
      fontSize: 11.5,
    );
    return Container(
      padding: const EdgeInsets.all(13),
      decoration: BoxDecoration(
        color: ObsidianColors.cardSurface,
        borderRadius: BorderRadius.circular(16),
        border: Border.all(color: ObsidianColors.borderSubtle),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Row(
            children: [
              Expanded(
                child: Text(
                  plan.isEmpty
                      ? (zh ? '默认模型' : 'Model')
                      : (zh ? '订阅方案' : 'Plan'),
                  style: label,
                ),
              ),
              BrandIcon(brandKey: instance.brandKey, size: 16),
            ],
          ),
          const SizedBox(height: 4),
          Tooltip(
            message: title,
            child: Text(
              title.isEmpty ? '—' : title,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: const TextStyle(
                color: ObsidianColors.textPrimary,
                fontSize: 16.5,
                fontWeight: FontWeight.w700,
              ),
            ),
          ),
          const Divider(color: ObsidianColors.borderSubtle, height: 20),
          _row(
            spent
                ? (zh ? '累计使用积分' : 'Credits used')
                : (zh ? '积分余额' : 'Credits'),
            credits,
          ),
          const SizedBox(height: 9),
          if (resets != null)
            _row(zh ? '额度重置' : 'Resets', zh ? '$resets次' : '${resets}x')
          else
            _row(
              zh ? '近 30 天调用' : '30d Calls',
              formatCompactTokens(instance.calls30d),
            ),
        ],
      ),
    );
  }

  Widget _row(String title, String value) => Wrap(
    alignment: WrapAlignment.spaceBetween,
    crossAxisAlignment: WrapCrossAlignment.center,
    spacing: 6,
    children: [
      Text(
        title,
        style: const TextStyle(
          color: ObsidianColors.textSecondary,
          fontSize: 11.5,
        ),
      ),
      Text(
        value,
        style: const TextStyle(
          color: ObsidianColors.textPrimary,
          fontSize: 13,
          fontWeight: FontWeight.w700,
          fontFeatures: tabularDigits,
        ),
      ),
    ],
  );
}
