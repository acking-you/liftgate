import 'package:material_ui/material_ui.dart';

import '../models/sidebar_models.dart';
import '../state/sidebar_controller.dart';
import '../theme/obsidian_theme.dart';
import 'usage_chart.dart';

/// The same time periods and units are used for one account and the gateway.
class UsageCounters extends StatelessWidget {
  const UsageCounters({super.key, required this.usage, required this.zh});
  final SidebarUsage usage;
  final bool zh;

  @override
  Widget build(BuildContext context) {
    final overview = usage is SidebarOverview;
    final metrics = [
      (zh ? '今日 Tokens' : 'Today', formatCompactTokens(usage.tokens1d)),
      (zh ? '30 天 Tokens' : '30d Tokens', formatCompactTokens(usage.tokens30d)),
      (zh ? '累计 Tokens' : 'All Tokens', formatCompactTokens(usage.tokensAll)),
      if (overview)
        (
          zh ? '30 天成本' : '30d Cost',
          formatUsd(usage.cost30dUsd, compactLarge: true),
        ),
    ];
    final row = Row(
      children: [
        for (var i = 0; i < metrics.length; i++) ...[
          if (overview && i > 0)
            const SizedBox(
              height: 26,
              child: VerticalDivider(
                width: 14,
                color: ObsidianColors.borderSubtle,
              ),
            ),
          Expanded(
            child: _Metric(
              title: metrics[i].$1,
              value: metrics[i].$2,
              accent: overview && i == metrics.length - 1,
            ),
          ),
        ],
      ],
    );
    if (!overview) return row;
    return DecoratedBox(
      decoration: BoxDecoration(
        color: ObsidianColors.cardSurface,
        borderRadius: BorderRadius.circular(15),
        border: Border.all(color: ObsidianColors.borderSubtle),
      ),
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 11),
        child: row,
      ),
    );
  }
}

class UsageSection extends StatelessWidget {
  const UsageSection({
    super.key,
    required this.usage,
    required this.controller,
  });
  final SidebarUsage usage;
  final SidebarController controller;

  @override
  Widget build(BuildContext context) {
    final zh = controller.zh;
    final savings = formatUsd(usage.cacheSavings30dUsd, compactLarge: true);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (usage.hasSeries) ...[
          Row(
            children: [
              Expanded(
                flex: 4,
                child: _Metric(
                  title: zh ? '估算成本' : 'Est. Cost',
                  value: formatUsd(usage.cost30dUsd, compactLarge: true),
                  caption: zh ? '近 30 天' : 'Last 30d',
                  size: 21,
                ),
              ),
              Expanded(
                flex: 11,
                child: Padding(
                  padding: const EdgeInsets.symmetric(horizontal: 8),
                  child: UsagePlot(points: usage.dailyCostBars, zh: zh),
                ),
              ),
              Expanded(
                flex: 4,
                child: _Metric(
                  title: zh ? '今日' : 'Today',
                  value: formatUsd(usage.cost1dUsd, compactLarge: true),
                  caption: usage.cacheSavings30dUsd > 0.1
                      ? (zh ? '30 天省 $savings' : '30d saved $savings')
                      : (zh ? '估算值' : 'Estimated'),
                  end: true,
                  size: 17,
                ),
              ),
            ],
          ),
          if (usage.unpricedCalls30d > 0)
            Padding(
              padding: const EdgeInsets.only(top: 6),
              child: Text(
                zh
                    ? '有 ${usage.unpricedCalls30d} 次调用缺少价格，未计入成本'
                    : '${usage.unpricedCalls30d} calls without pricing excluded from cost',
                style: const TextStyle(
                  color: ObsidianColors.quotaWarn,
                  fontSize: 11,
                ),
              ),
            ),
          const SizedBox(height: 16),
        ],
        TokenActivity(
          mode: controller.activityMode,
          onModeChanged: controller.setActivityMode,
          usage: usage,
          zh: zh,
        ),
      ],
    );
  }
}

class _Metric extends StatelessWidget {
  const _Metric({
    required this.title,
    required this.value,
    this.caption,
    this.accent = false,
    this.size = 15,
    this.end = false,
  });
  final String title, value;
  final String? caption;
  final bool accent, end;
  final double size;

  @override
  Widget build(BuildContext context) {
    const secondary = TextStyle(
      color: ObsidianColors.textMuted,
      fontSize: 10.5,
    );
    return Tooltip(
      message: [title, value, ?caption].join('  '),
      child: Column(
        crossAxisAlignment: end
            ? CrossAxisAlignment.end
            : CrossAxisAlignment.start,
        children: [
          Text(
            title,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: secondary,
          ),
          const SizedBox(height: 3),
          FittedBox(
            fit: BoxFit.scaleDown,
            child: Text(
              value,
              style: TextStyle(
                fontWeight: FontWeight.w700,
                fontSize: size,
                fontFeatures: tabularDigits,
                color: accent
                    ? ObsidianColors.quotaHealthyStart
                    : ObsidianColors.textPrimary,
              ),
            ),
          ),
          if (caption != null)
            Text(
              caption!,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: secondary,
            ),
        ],
      ),
    );
  }
}

class QuotaBar extends StatelessWidget {
  const QuotaBar({
    super.key,
    required this.remaining,
    required this.color,
    this.height = 4.5,
  });
  final double? remaining;
  final Color color;
  final double height;
  @override
  Widget build(BuildContext context) => ClipRRect(
    borderRadius: BorderRadius.circular(height),
    child: LinearProgressIndicator(
      value: ((remaining ?? 0) / 100).clamp(0, 1),
      minHeight: height,
      backgroundColor: ObsidianColors.quotaTrack,
      valueColor: AlwaysStoppedAnimation(color),
    ),
  );
}
