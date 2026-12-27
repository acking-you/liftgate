import 'package:material_ui/material_ui.dart';

import '../../theme/desktop_theme.dart';
import '../../ui/panel_button.dart';
import '../../ui/panel_row.dart';
import '../../ui/setting_rows.dart';
import '../gateway/format.dart';
import '../gateway/snapshot.dart';

import 'activity_mode.dart';
import 'usage_chart.dart';

class UsageSummary extends StatelessWidget {
  const UsageSummary({
    super.key,
    required this.usage,
    required this.zh,
    required this.onOpen,
  });
  final SidebarUsage usage;
  final bool zh;
  final VoidCallback onOpen;

  @override
  Widget build(BuildContext context) {
    Widget metric(String label, String value) => Expanded(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        spacing: 3,
        children: [
          Text(
            label,
            style: context.caption,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
          ),
          FittedBox(
            fit: BoxFit.scaleDown,
            child: Text(
              value,
              style: context.title.copyWith(
                fontSize: context.mac ? 22 : 23,
                fontFeatures: tabularDigits,
                letterSpacing: -.6,
              ),
            ),
          ),
        ],
      ),
    );
    return Column(
      children: [
        PanelButton(
          tooltip: zh ? '查看用量与费用趋势' : 'View usage and cost history',
          onTap: onOpen,
          padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 12),
          child: Row(
            spacing: 10,
            children: [
              metric(
                zh ? '今日 Token' : 'Tokens today',
                formatCompactTokens(usage.tokens1d),
              ),
              metric(
                zh ? '今日估算费用' : 'Est. cost today',
                formatUsd(usage.cost1dUsd, compactLarge: true),
              ),
              if (usage.dailyCostBars.isNotEmpty &&
                  MediaQuery.sizeOf(context).width >= 350)
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    spacing: 3,
                    children: [
                      Text(
                        zh ? '近 30 天费用' : 'Cost · 30 days',
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: context.caption,
                      ),
                      UsagePlot(
                        points: usage.dailyCostBars,
                        compact: true,
                        zh: zh,
                      ),
                    ],
                  ),
                ),
              SymbolIcon.next.icon(context, size: 12),
            ],
          ),
        ),
        const SizedBox(height: 3),
        const Divider(indent: 10, endIndent: 10),
      ],
    );
  }
}

class UsageSection extends StatelessWidget {
  const UsageSection({
    super.key,
    required this.usage,
    required this.zh,
    required this.mode,
    required this.onChanged,
  });
  final SidebarUsage usage;
  final bool zh;
  final ActivityMode mode;
  final ValueChanged<ActivityMode> onChanged;

  @override
  Widget build(BuildContext context) {
    final values = mode.series(usage);
    final labels = {
      ActivityMode.daily: zh ? '每日' : 'Daily',
      ActivityMode.weekly: zh ? '每周' : 'Weekly',
      ActivityMode.cumulative: zh ? '累计' : 'Total',
    };
    final tabs = PanelSegments(mode, labels, onChanged);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (values.isNotEmpty)
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
            child: Column(
              spacing: 12,
              children: [
                Row(
                  children: [
                    Expanded(
                      child: Text(
                        zh ? 'Token 用量' : 'Tokens',
                        style: context.body.copyWith(
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                    ),
                    Flexible(
                      flex: 2,
                      child: Align(
                        alignment: Alignment.centerRight,
                        child: FittedBox(fit: BoxFit.scaleDown, child: tabs),
                      ),
                    ),
                  ],
                ),
                UsagePlot(
                  key: ValueKey(mode),
                  points: values,
                  zh: zh,
                  mode: mode,
                ),
              ],
            ),
          )
        else
          Padding(
            padding: const EdgeInsets.all(10),
            child: Text(
              zh ? '暂无用量历史' : 'Usage history unavailable',
              style: context.caption,
            ),
          ),
        ValueRow(
          zh ? '今日 Token' : 'Tokens today',
          formatCompactTokens(usage.tokens1d),
        ),
        ValueRow(
          zh ? '近 30 天 Token' : 'Tokens · 30 days',
          formatCompactTokens(usage.tokens30d),
        ),
        ValueRow(
          zh ? '累计 Token' : 'All-time tokens',
          formatCompactTokens(usage.tokensAll),
        ),
        if (usage.calls30d != null)
          ValueRow(
            zh ? '近 30 天请求' : 'Requests · 30 days',
            formatCompactTokens(usage.calls30d),
          ),
        const Divider(height: 18, indent: 10, endIndent: 10),
        ValueRow(zh ? '今日估算费用' : 'Est. cost today', formatUsd(usage.cost1dUsd)),
        ValueRow(
          zh ? '近 30 天估算费用' : 'Est. cost · 30 days',
          formatUsd(usage.cost30dUsd),
        ),
        if (usage.dailyCostBars.isNotEmpty)
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 6),
            child: UsagePlot(points: usage.dailyCostBars, zh: zh),
          ),
        if (usage.cacheSavings30dUsd > .1)
          ValueRow(
            zh ? '近 30 天缓存节省' : 'Cache savings · 30 days',
            formatUsd(usage.cacheSavings30dUsd),
          ),
        if (usage.unpricedCalls30d > 0)
          Padding(
            padding: const EdgeInsets.all(10),
            child: Text(
              zh
                  ? '${usage.unpricedCalls30d} 次请求无定价，未计入费用'
                  : '${usage.unpricedCalls30d} unpriced calls excluded',
              style: context.caption.copyWith(color: context.warning),
            ),
          ),
      ],
    );
  }
}
