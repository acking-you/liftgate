import 'package:material_ui/material_ui.dart';

import '../models/sidebar_models.dart';
import '../state/sidebar_controller.dart';
import '../theme/brand_icons.dart';
import '../theme/obsidian_theme.dart';
import 'activity_heatmap.dart';
import 'cost_bar_chart.dart';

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
          _buildCostSection(zh),
          const SizedBox(height: 18),
          ActivityHeatmapSection(
            mode: controller.activityMode,
            onModeChanged: controller.setActivityMode,
            heatmap: instance.heatmap,
            weeklySeries: instance.weeklySeries,
            cumulativeSeries: instance.cumulativeSeries,
            zh: zh,
          ),
        ],
      ),
    );
  }

  Widget _buildInstanceHeader(bool zh) {
    return Row(
      children: <Widget>[
        BrandIcon(
          brandKey: instance.brandKey,
          size: 16,
          withBadge: true,
        ),
        const SizedBox(width: 9),
        Expanded(
          child: Row(
            children: <Widget>[
              Flexible(
                child: Text(
                  instance.displayName,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: const TextStyle(
                    color: ObsidianColors.textPrimary,
                    fontSize: 16,
                    fontWeight: FontWeight.w600,
                    letterSpacing: -0.2,
                  ),
                ),
              ),
              const SizedBox(width: 8),
              _statusDotPill(zh),
            ],
          ),
        ),
        if (!instance.active && instance.loggedIn) ...<Widget>[
          _ActionMiniPill(
            label: zh ? '设为默认' : 'Set Default',
            onTap: () => controller.setActiveProvider(instance.id),
          ),
          const SizedBox(width: 6),
        ],
        _ActionMiniPill(
          label: 'Web',
          icon: Icons.open_in_new_rounded,
          onTap: () => controller.openWebRoute('/providers/${instance.id}'),
        ),
      ],
    );
  }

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
    return SizedBox(
      height: 24,
      child: ListView.separated(
        scrollDirection: Axis.horizontal,
        itemCount: meters.length,
        separatorBuilder: (_, _) => const SizedBox(width: 6),
        itemBuilder: (context, index) {
          final m = meters[index];
          final selected = active?.uniqueKey == m.uniqueKey;
          final pctText =
              m.remainingPct != null ? ' ${m.remainingPct!.round()}%' : '';
          final meterTitle = localizedMeterLabel(m, zh: zh);
          final title = m.groupLabel.isNotEmpty &&
                  m.groupLabel.toLowerCase() != meterTitle.toLowerCase() &&
                  meters.any((other) => other.groupId != m.groupId)
              ? '${m.groupLabel} · $meterTitle'
              : meterTitle;
          return GestureDetector(
            onTap: () => controller.selectMeter(instance.id, m.uniqueKey),
            child: MouseRegion(
              cursor: SystemMouseCursors.click,
              child: AnimatedContainer(
                duration: const Duration(milliseconds: 120),
                padding: const EdgeInsets.symmetric(horizontal: 9, vertical: 3),
                decoration: BoxDecoration(
                  color: selected
                      ? ObsidianColors.chipActive
                      : ObsidianColors.chipIdle,
                  borderRadius: BorderRadius.circular(12),
                  border: Border.all(
                    color: selected
                        ? ObsidianColors.borderActive
                        : ObsidianColors.borderSubtle,
                    width: 0.8,
                  ),
                ),
                child: Text(
                  '$title$pctText',
                  style: TextStyle(
                    color: selected
                        ? ObsidianColors.textPrimary
                        : ObsidianColors.textSecondary,
                    fontSize: 10.8,
                    fontWeight: selected ? FontWeight.w600 : FontWeight.w500,
                    fontFeatures: tabularDigits,
                  ),
                ),
              ),
            ),
          );
        },
      ),
    );
  }

  Widget _buildQuotaAndAccountSplit(bool zh, SidebarQuotaMeter? meter) {
    final remaining = meter?.remainingPct;
    final used = meter?.usedPct ??
        (remaining != null ? (100.0 - remaining).clamp(0.0, 100.0) : null);
    final barColor = ObsidianColors.quotaColorForRemaining(
      remaining,
      blocked: instance.quotaBlocked,
    );
    final resetText = formatResetCountdown(meter?.resetsAtUnixMs, zh: zh);

    return Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: <Widget>[
        // Left: Quota gauge + 3 token counters (exact reference layout)
        Expanded(
          flex: 60,
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: <Widget>[
              Row(
                mainAxisAlignment: MainAxisAlignment.spaceBetween,
                children: <Widget>[
                  Flexible(
                    child: Text(
                      localizedMeterLabel(meter, zh: zh),
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: const TextStyle(
                        color: ObsidianColors.textSecondary,
                        fontSize: 12,
                        fontWeight: FontWeight.w500,
                      ),
                    ),
                  ),
                  if (resetText.isNotEmpty)
                    Text(
                      resetText,
                      style: const TextStyle(
                        color: ObsidianColors.textSecondary,
                        fontSize: 11.5,
                        fontFeatures: tabularDigits,
                      ),
                    ),
                ],
              ),
              const SizedBox(height: 6),
              Row(
                crossAxisAlignment: CrossAxisAlignment.baseline,
                textBaseline: TextBaseline.alphabetic,
                children: <Widget>[
                  Text(
                    remaining != null
                        ? '${remaining.round()}%'
                        : (instance.loggedIn ? (zh ? '正常' : 'OK') : '—'),
                    style: const TextStyle(
                      color: ObsidianColors.textPrimary,
                      fontSize: 32,
                      fontWeight: FontWeight.w700,
                      letterSpacing: -0.9,
                      height: 1.05,
                      fontFeatures: tabularDigits,
                    ),
                  ),
                  const SizedBox(width: 6),
                  Text(
                    remaining != null
                        ? (zh ? '剩余' : 'left')
                        : (instance.quotaErrorKind == 'unsupported'
                            ? (zh ? '按量计费' : 'Pay-as-you-go')
                            : (zh ? '无配额窗口' : 'No quota meter')),
                    style: const TextStyle(
                      color: ObsidianColors.textSecondary,
                      fontSize: 12,
                    ),
                  ),
                  const Spacer(),
                  if (used != null)
                    Text(
                      zh ? '已用 ${used.round()}%' : '${used.round()}% used',
                      style: const TextStyle(
                        color: ObsidianColors.textSecondary,
                        fontSize: 11.5,
                        fontFeatures: tabularDigits,
                      ),
                    ),
                ],
              ),
              const SizedBox(height: 10),
              _QuotaProgressBar(
                fraction: remaining != null ? (remaining / 100.0).clamp(0.0, 1.0) : (instance.loggedIn ? 1.0 : 0.0),
                color: barColor,
                dimmed: remaining == null,
              ),
              if (meter?.windowUsd != null && meter!.windowUsd! > 0) ...<Widget>[
                const SizedBox(height: 6),
                Text(
                  zh
                      ? '窗口估值 ${formatUsd(meter.windowUsd!)} · 剩余约 ${formatUsd(meter.remainingUsd ?? 0)}'
                      : 'Window ~${formatUsd(meter.windowUsd!)} · ${formatUsd(meter.remainingUsd ?? 0)} left',
                  style: const TextStyle(
                    color: ObsidianColors.textMuted,
                    fontSize: 10.5,
                    fontFeatures: tabularDigits,
                  ),
                ),
              ] else if (instance.quotaError != null &&
                  instance.quotaErrorKind != 'unsupported') ...<Widget>[
                const SizedBox(height: 6),
                Text(
                  instance.quotaError!,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: const TextStyle(
                    color: ObsidianColors.quotaWarn,
                    fontSize: 10.5,
                  ),
                ),
              ],
              const SizedBox(height: 16),
              Row(
                children: <Widget>[
                  Expanded(
                    child: _TokenMetricTile(
                      label: zh ? '近 1 天 Tokens' : '1d Tokens',
                      value: formatCompactTokens(instance.tokens1d),
                    ),
                  ),
                  Expanded(
                    child: _TokenMetricTile(
                      label: zh ? '30 天 Tokens' : '30d Tokens',
                      value: formatCompactTokens(instance.tokens30d),
                    ),
                  ),
                  Expanded(
                    child: _TokenMetricTile(
                      label: zh ? '累计 Tokens' : 'All Tokens',
                      value: formatCompactTokens(instance.tokensAll),
                    ),
                  ),
                ],
              ),
            ],
          ),
        ),
        const SizedBox(width: 14),
        // Right: Dark Account / Plan card with metallic badge (exact reference layout)
        Expanded(
          flex: 40,
          child: _AccountInfoCard(instance: instance, zh: zh),
        ),
      ],
    );
  }

  Widget _buildCostSection(bool zh) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: <Widget>[
        Row(
          crossAxisAlignment: CrossAxisAlignment.center,
          children: <Widget>[
            SizedBox(
              width: 96,
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: <Widget>[
                  Text(
                    zh ? '成本估算' : 'Cost Est.',
                    style: const TextStyle(
                      color: ObsidianColors.textSecondary,
                      fontSize: 12,
                    ),
                  ),
                  const SizedBox(height: 4),
                  Text(
                    formatUsd(instance.cost30dUsd, compactLarge: true),
                    style: const TextStyle(
                      color: ObsidianColors.textPrimary,
                      fontSize: 22,
                      fontWeight: FontWeight.w700,
                      letterSpacing: -0.5,
                      fontFeatures: tabularDigits,
                    ),
                  ),
                  const SizedBox(height: 2),
                  Text(
                    zh ? '近 30 天' : 'Last 30d',
                    style: const TextStyle(
                      color: ObsidianColors.textMuted,
                      fontSize: 11,
                    ),
                  ),
                ],
              ),
            ),
            const SizedBox(width: 8),
            Expanded(
              child: CostBarChart(
                points: instance.dailyCostBars,
                zh: zh,
                height: 52,
              ),
            ),
            const SizedBox(width: 10),
            SizedBox(
              width: 78,
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.end,
                children: <Widget>[
                  Text(
                    zh ? '近 1 天' : 'Last 1d',
                    style: const TextStyle(
                      color: ObsidianColors.textSecondary,
                      fontSize: 11.5,
                    ),
                  ),
                  const SizedBox(height: 4),
                  Text(
                    formatUsd(instance.cost1dUsd),
                    style: const TextStyle(
                      color: ObsidianColors.textPrimary,
                      fontSize: 18,
                      fontWeight: FontWeight.w700,
                      letterSpacing: -0.3,
                      fontFeatures: tabularDigits,
                    ),
                  ),
                  const SizedBox(height: 2),
                  Text(
                    instance.cacheSavings30dUsd > 0.1
                        ? (zh
                            ? '省 ${formatUsd(instance.cacheSavings30dUsd, compactLarge: true)}'
                            : 'Saved ${formatUsd(instance.cacheSavings30dUsd, compactLarge: true)}')
                        : (zh ? '估算值' : 'Estimated'),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: const TextStyle(
                      color: ObsidianColors.textMuted,
                      fontSize: 10.5,
                    ),
                  ),
                ],
              ),
            ),
          ],
        ),
      ],
    );
  }
}

class _QuotaProgressBar extends StatelessWidget {
  const _QuotaProgressBar({
    required this.fraction,
    required this.color,
    this.dimmed = false,
  });

  final double fraction;
  final Color color;
  final bool dimmed;

  @override
  Widget build(BuildContext context) {
    final clamped = fraction.clamp(0.0, 1.0);
    return Container(
      height: 7.5,
      decoration: BoxDecoration(
        color: ObsidianColors.quotaTrack,
        borderRadius: BorderRadius.circular(999),
      ),
      child: LayoutBuilder(
        builder: (context, constraints) {
          final w = constraints.maxWidth * clamped;
          return Align(
            alignment: Alignment.centerLeft,
            child: AnimatedContainer(
              duration: const Duration(milliseconds: 260),
              curve: Curves.easeOutCubic,
              width: w,
              height: 7.5,
              decoration: BoxDecoration(
                borderRadius: BorderRadius.circular(999),
                gradient: LinearGradient(
                  colors: <Color>[
                    color.withValues(alpha: dimmed ? 0.35 : 0.92),
                    color.withValues(alpha: dimmed ? 0.45 : 1.0),
                  ],
                ),
                boxShadow: dimmed || clamped <= 0.01
                    ? null
                    : <BoxShadow>[
                        BoxShadow(
                          color: color.withValues(alpha: 0.42),
                          blurRadius: 10,
                          spreadRadius: 0.4,
                        ),
                      ],
              ),
            ),
          );
        },
      ),
    );
  }
}

class _TokenMetricTile extends StatelessWidget {
  const _TokenMetricTile({
    required this.label,
    required this.value,
  });

  final String label;
  final String value;

  @override
  Widget build(BuildContext context) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: <Widget>[
        Text(
          label,
          maxLines: 1,
          overflow: TextOverflow.ellipsis,
          style: const TextStyle(
            color: ObsidianColors.textMuted,
            fontSize: 10.5,
          ),
        ),
        const SizedBox(height: 3),
        Text(
          value,
          style: const TextStyle(
            color: ObsidianColors.textPrimary,
            fontSize: 15.5,
            fontWeight: FontWeight.w700,
            letterSpacing: -0.2,
            fontFeatures: tabularDigits,
          ),
        ),
      ],
    );
  }
}

class _AccountInfoCard extends StatelessWidget {
  const _AccountInfoCard({
    required this.instance,
    required this.zh,
  });

  final SidebarInstance instance;
  final bool zh;

  @override
  Widget build(BuildContext context) {
    final planTitle = (instance.plan != null && instance.plan!.trim().isNotEmpty)
        ? instance.plan!.trim()
        : _prettyDriver(instance.driver);
    final creditsText = instance.creditsUnlimited
        ? (zh ? '无限' : '∞')
        : (instance.creditsBalance != null &&
                instance.creditsBalance!.trim().isNotEmpty)
            ? instance.creditsBalance!.trim()
            : instance.creditsMilli > 0
                ? (instance.creditsMilli / 1000.0).toStringAsFixed(1)
                : '0';
    final bottomLabel = instance.resetCredits != null
        ? (zh ? '额度重置' : 'Resets')
        : (zh ? '实例调用' : '30d Calls');
    final bottomValue = instance.resetCredits != null
        ? (zh ? '${instance.resetCredits}次' : '${instance.resetCredits}x')
        : formatCompactTokens(instance.calls30d);

    return Container(
      padding: const EdgeInsets.all(13),
      decoration: BoxDecoration(
        color: ObsidianColors.cardSurface,
        borderRadius: BorderRadius.circular(16),
        border: Border.all(color: ObsidianColors.borderSubtle, width: 0.9),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: <Widget>[
          Text(
            zh ? '账户' : 'Account',
            style: const TextStyle(
              color: ObsidianColors.textSecondary,
              fontSize: 11.5,
            ),
          ),
          const SizedBox(height: 3),
          Text(
            planTitle,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: const TextStyle(
              color: ObsidianColors.textPrimary,
              fontSize: 16.5,
              fontWeight: FontWeight.w700,
              letterSpacing: -0.2,
            ),
          ),
          const SizedBox(height: 11),
          Row(
            mainAxisAlignment: MainAxisAlignment.spaceBetween,
            children: <Widget>[
              Text(
                zh ? '积分' : 'Credits',
                style: const TextStyle(
                  color: ObsidianColors.textSecondary,
                  fontSize: 11.5,
                ),
              ),
              Text(
                creditsText,
                style: const TextStyle(
                  color: ObsidianColors.textPrimary,
                  fontSize: 13.5,
                  fontWeight: FontWeight.w700,
                  fontFeatures: tabularDigits,
                ),
              ),
            ],
          ),
          const SizedBox(height: 10),
          Row(
            children: <Widget>[
              // Metallic platinum card emblem matching the screenshot
              Container(
                width: 58,
                height: 36,
                decoration: BoxDecoration(
                  borderRadius: BorderRadius.circular(7),
                  gradient: const LinearGradient(
                    begin: Alignment.topLeft,
                    end: Alignment.bottomRight,
                    colors: <Color>[
                      Color(0xFFF3F5F9),
                      Color(0xFFD6DBE4),
                      Color(0xFFBAC2CF),
                    ],
                  ),
                  boxShadow: <BoxShadow>[
                    BoxShadow(
                      color: Colors.black.withValues(alpha: 0.35),
                      blurRadius: 6,
                      offset: const Offset(0, 2),
                    ),
                  ],
                ),
                alignment: Alignment.center,
                child: BrandIcon(
                  brandKey: instance.brandKey,
                  size: 16,
                  monochromeColor: const Color(0xFF5A606E),
                ),
              ),
              const SizedBox(width: 8),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.end,
                  children: <Widget>[
                    Text(
                      bottomLabel,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: const TextStyle(
                        color: ObsidianColors.textMuted,
                        fontSize: 10.5,
                      ),
                    ),
                    const SizedBox(height: 2),
                    Text(
                      bottomValue,
                      style: const TextStyle(
                        color: ObsidianColors.textPrimary,
                        fontSize: 14,
                        fontWeight: FontWeight.w700,
                        fontFeatures: tabularDigits,
                      ),
                    ),
                  ],
                ),
              ),
            ],
          ),
        ],
      ),
    );
  }

  static String _prettyDriver(String driver) {
    return switch (driver) {
      'codex_app_server' => 'Codex',
      'agy_acp' => 'Antigravity',
      'grok_acp' => 'Grok CLI',
      'grok_bot' => 'Grok Bot',
      'codebuddy_acp' => 'CodeBuddy',
      'gemini_app' => 'Gemini App',
      'google_gemini' => 'Gemini API',
      'openai_responses' => 'OpenAI API',
      'anthropic_messages' => 'Anthropic',
      'pi_rpc' => 'Pi Agent',
      'omp_rpc' => 'Oh My Pi',
      _ => driver,
    };
  }
}

class _ActionMiniPill extends StatefulWidget {
  const _ActionMiniPill({
    required this.label,
    required this.onTap,
    this.icon,
  });

  final String label;
  final VoidCallback onTap;
  final IconData? icon;

  @override
  State<_ActionMiniPill> createState() => _ActionMiniPillState();
}

class _ActionMiniPillState extends State<_ActionMiniPill> {
  bool _hovered = false;

  @override
  Widget build(BuildContext context) {
    return MouseRegion(
      cursor: SystemMouseCursors.click,
      onEnter: (_) => setState(() => _hovered = true),
      onExit: (_) => setState(() => _hovered = false),
      child: GestureDetector(
        onTap: widget.onTap,
        child: AnimatedContainer(
          duration: const Duration(milliseconds: 120),
          padding: const EdgeInsets.symmetric(horizontal: 9, vertical: 4),
          decoration: BoxDecoration(
            color: _hovered
                ? ObsidianColors.chipActive
                : ObsidianColors.chipIdle,
            borderRadius: BorderRadius.circular(12),
            border: Border.all(
              color: _hovered
                  ? ObsidianColors.borderActive
                  : ObsidianColors.borderSubtle,
              width: 0.8,
            ),
          ),
          child: Row(
            mainAxisSize: MainAxisSize.min,
            children: <Widget>[
              Text(
                widget.label,
                style: const TextStyle(
                  color: ObsidianColors.textPrimary,
                  fontSize: 11,
                  fontWeight: FontWeight.w500,
                ),
              ),
              if (widget.icon != null) ...<Widget>[
                const SizedBox(width: 4),
                Icon(
                  widget.icon,
                  size: 11.5,
                  color: ObsidianColors.textSecondary,
                ),
              ],
            ],
          ),
        ),
      ),
    );
  }
}
