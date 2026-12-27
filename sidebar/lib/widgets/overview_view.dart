import 'package:material_ui/material_ui.dart';

import '../models/sidebar_models.dart';
import '../state/sidebar_controller.dart';
import '../theme/brand_icons.dart';
import '../theme/obsidian_theme.dart';
import 'activity_heatmap.dart';
import 'cost_bar_chart.dart';

/// Overview mode (`总览`) listing every logged-in account instance with live quota bars,
/// quick Web jump links, and aggregate 30-day spend & token heatmap.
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
    final overview = snapshot.overview;
    final instances = controller.visibleInstances;

    return SingleChildScrollView(
      padding: const EdgeInsets.fromLTRB(18, 6, 18, 12),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: <Widget>[
          if (!snapshot.gateway.connected) ...<Widget>[
            _buildOfflineBanner(zh),
            const SizedBox(height: 12),
          ],
          _buildSummaryStrip(zh, overview),
          const SizedBox(height: 14),
          Row(
            children: <Widget>[
              Text(
                zh ? '账号实例' : 'Account Instances',
                style: const TextStyle(
                  color: ObsidianColors.textPrimary,
                  fontSize: 13.5,
                  fontWeight: FontWeight.w600,
                ),
              ),
              const SizedBox(width: 8),
              Expanded(
                child: Text(
                  zh
                      ? '${overview.loggedInCount} 已登录 / ${overview.totalCount} 总计'
                      : '${overview.loggedInCount} ready / ${overview.totalCount} total',
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: const TextStyle(
                    color: ObsidianColors.textMuted,
                    fontSize: 11,
                    fontFeatures: tabularDigits,
                  ),
                ),
              ),
              const SizedBox(width: 8),
              _InlineLinkButton(
                label: zh ? '在 Web 管理' : 'Manage in Web',
                onTap: () => controller.openWebRoute('/providers'),
              ),
            ],
          ),
          const SizedBox(height: 8),
          if (instances.isEmpty)
            _buildEmptyInstances(zh)
          else
            Column(
              children: <Widget>[
                for (final inst in instances) ...<Widget>[
                  _InstanceRowCard(
                    instance: inst,
                    zh: zh,
                    onOpenDetail: () => controller.selectInstance(inst.id),
                    onOpenWeb: () =>
                        controller.openWebRoute('/providers/${inst.id}'),
                  ),
                  const SizedBox(height: 7),
                ],
              ],
            ),
          const SizedBox(height: 10),
          if (overview.hasSeries) _buildAggregateCostRow(zh, overview),
          const SizedBox(height: 16),
          ActivityHeatmapSection(
            mode: controller.activityMode,
            onModeChanged: controller.setActivityMode,
            usage: overview,
            zh: zh,
          ),
        ],
      ),
    );
  }

  Widget _buildOfflineBanner(bool zh) {
    final gateway = snapshot.gateway;
    final status = gateway.starting
        ? (zh ? '网关启动中' : 'Gateway starting')
        : gateway.error == 'access_denied'
        ? (zh ? '需要授权' : 'Access denied')
        : (zh ? '网关离线' : 'Gateway offline');
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
      decoration: BoxDecoration(
        color: ObsidianColors.quotaWarn.withValues(alpha: 0.11),
        borderRadius: BorderRadius.circular(13),
        border: Border.all(
          color: ObsidianColors.quotaWarn.withValues(alpha: 0.35),
          width: 0.9,
        ),
      ),
      child: Row(
        children: <Widget>[
          const Icon(
            Icons.cloud_off_rounded,
            size: 16,
            color: ObsidianColors.quotaWarn,
          ),
          const SizedBox(width: 10),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: <Widget>[
                Text(
                  '$status (${gateway.targetName})',
                  maxLines: 2,
                  overflow: TextOverflow.ellipsis,
                  style: const TextStyle(
                    color: ObsidianColors.textPrimary,
                    fontSize: 12,
                    fontWeight: FontWeight.w600,
                  ),
                ),
                if (gateway.error == 'access_denied')
                  Text(
                    zh ? '请检查配对或登录状态' : 'Check pairing or sign-in',
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: const TextStyle(
                      color: ObsidianColors.textSecondary,
                      fontSize: 10.5,
                    ),
                  ),
              ],
            ),
          ),
          if (gateway.canStart)
            GestureDetector(
              onTap: controller.startingGateway
                  ? null
                  : () => controller.startLocalGateway(),
              child: MouseRegion(
                cursor: SystemMouseCursors.click,
                child: Container(
                  padding: const EdgeInsets.symmetric(
                    horizontal: 10,
                    vertical: 5,
                  ),
                  decoration: BoxDecoration(
                    color: ObsidianColors.quotaHealthyStart,
                    borderRadius: BorderRadius.circular(10),
                  ),
                  child: Text(
                    controller.startingGateway
                        ? (zh ? '启动中…' : 'Starting…')
                        : (zh ? '启动网关' : 'Start'),
                    style: const TextStyle(
                      color: Color(0xFF0A0D0B),
                      fontSize: 11,
                      fontWeight: FontWeight.w700,
                    ),
                  ),
                ),
              ),
            ),
        ],
      ),
    );
  }

  Widget _buildSummaryStrip(bool zh, SidebarOverview overview) {
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 11),
      decoration: BoxDecoration(
        color: ObsidianColors.cardSurface,
        borderRadius: BorderRadius.circular(15),
        border: Border.all(color: ObsidianColors.borderSubtle, width: 0.9),
      ),
      child: Row(
        children: <Widget>[
          Expanded(
            child: _KpiColumn(
              label: zh ? '近 1 天 Tokens' : '1d Tokens',
              value: formatCompactTokens(overview.tokens1d),
            ),
          ),
          _divider(),
          Expanded(
            child: _KpiColumn(
              label: zh ? '30 天 Tokens' : '30d Tokens',
              value: formatCompactTokens(overview.tokens30d),
            ),
          ),
          _divider(),
          Expanded(
            child: _KpiColumn(
              label: zh ? '累计 Tokens' : 'All Tokens',
              value: formatCompactTokens(overview.tokensAll),
            ),
          ),
          _divider(),
          Expanded(
            child: _KpiColumn(
              label: zh ? '30 天成本' : '30d Cost',
              value: formatUsd(overview.cost30dUsd, compactLarge: true),
              accent: true,
            ),
          ),
        ],
      ),
    );
  }

  Widget _divider() {
    return Container(
      width: 1,
      height: 26,
      margin: const EdgeInsets.symmetric(horizontal: 6),
      color: ObsidianColors.borderSubtle,
    );
  }

  Widget _buildEmptyInstances(bool zh) {
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 18),
      decoration: BoxDecoration(
        color: ObsidianColors.cardSurface,
        borderRadius: BorderRadius.circular(14),
        border: Border.all(color: ObsidianColors.borderSubtle),
      ),
      child: Row(
        children: <Widget>[
          const Icon(
            Icons.person_add_alt_1_rounded,
            size: 18,
            color: ObsidianColors.textMuted,
          ),
          const SizedBox(width: 10),
          Expanded(
            child: Text(
              zh ? '暂无已登录的账号实例，点击右侧前往 Web 控制台添加或登录。' : 'No signed-in instances yet. Open the Web Dashboard to add or log in.',
              style: const TextStyle(
                color: ObsidianColors.textSecondary,
                fontSize: 12,
              ),
            ),
          ),
        ],
      ),
    );
  }

  Widget _buildAggregateCostRow(bool zh, SidebarOverview overview) {
    return Row(
      crossAxisAlignment: CrossAxisAlignment.center,
      children: <Widget>[
        SizedBox(
          width: 94,
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: <Widget>[
              Text(
                zh ? '总成本估算' : 'Total Cost',
                style: const TextStyle(
                  color: ObsidianColors.textSecondary,
                  fontSize: 11.5,
                ),
              ),
              const SizedBox(height: 3),
              Text(
                formatUsd(overview.cost30dUsd, compactLarge: true),
                style: const TextStyle(
                  color: ObsidianColors.textPrimary,
                  fontSize: 20,
                  fontWeight: FontWeight.w700,
                  fontFeatures: tabularDigits,
                ),
              ),
              Text(
                zh ? '近 30 天' : 'Last 30d',
                style: const TextStyle(
                  color: ObsidianColors.textMuted,
                  fontSize: 10.5,
                ),
              ),
            ],
          ),
        ),
        const SizedBox(width: 8),
        Expanded(
          child: CostBarChart(
            points: overview.dailyCostBars,
            zh: zh,
            height: 46,
          ),
        ),
        const SizedBox(width: 10),
        SizedBox(
          width: 72,
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.end,
            children: <Widget>[
              Text(
                zh ? '近 1 天' : 'Last 1d',
                style: const TextStyle(
                  color: ObsidianColors.textSecondary,
                  fontSize: 11,
                ),
              ),
              const SizedBox(height: 3),
              Text(
                formatUsd(overview.cost1dUsd),
                style: const TextStyle(
                  color: ObsidianColors.textPrimary,
                  fontSize: 16.5,
                  fontWeight: FontWeight.w700,
                  fontFeatures: tabularDigits,
                ),
              ),
              Text(
                zh ? '估算值' : 'Est.',
                style: const TextStyle(
                  color: ObsidianColors.textMuted,
                  fontSize: 10.5,
                ),
              ),
            ],
          ),
        ),
      ],
    );
  }
}

class _InstanceRowCard extends StatefulWidget {
  const _InstanceRowCard({
    required this.instance,
    required this.zh,
    required this.onOpenDetail,
    required this.onOpenWeb,
  });

  final SidebarInstance instance;
  final bool zh;
  final VoidCallback onOpenDetail;
  final VoidCallback onOpenWeb;

  @override
  State<_InstanceRowCard> createState() => _InstanceRowCardState();
}

class _InstanceRowCardState extends State<_InstanceRowCard> {
  bool _hovered = false;

  @override
  Widget build(BuildContext context) {
    final inst = widget.instance;
    final zh = widget.zh;
    final meter = inst.primaryMeter;
    final remaining = meter?.remainingPct;
    final barColor = ObsidianColors.quotaColorForRemaining(
      remaining,
      blocked: inst.quotaBlocked,
    );
    final resetStr = formatResetCountdown(
      meter?.resetsAtUnixMs,
      zh: zh,
      compact: true,
    );

    return MouseRegion(
      cursor: SystemMouseCursors.click,
      onEnter: (_) => setState(() => _hovered = true),
      onExit: (_) => setState(() => _hovered = false),
      child: GestureDetector(
        onTap: widget.onOpenDetail,
        child: AnimatedContainer(
          duration: const Duration(milliseconds: 130),
          padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 9.5),
          decoration: BoxDecoration(
            color: _hovered
                ? ObsidianColors.cardElevated
                : ObsidianColors.cardSurface,
            borderRadius: BorderRadius.circular(13),
            border: Border.all(
              color: inst.active
                  ? ObsidianColors.quotaHealthyStart.withValues(alpha: 0.35)
                  : (_hovered
                        ? ObsidianColors.borderMedium
                        : ObsidianColors.borderSubtle),
              width: 0.9,
            ),
          ),
          child: Row(
            children: <Widget>[
              BrandIcon(brandKey: inst.brandKey, size: 14, withBadge: true),
              const SizedBox(width: 10),
              Expanded(
                flex: 42,
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: <Widget>[
                    Row(
                      children: <Widget>[
                        Flexible(
                          child: Text(
                            inst.displayName,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: const TextStyle(
                              color: ObsidianColors.textPrimary,
                              fontSize: 12.8,
                              fontWeight: FontWeight.w600,
                            ),
                          ),
                        ),
                        if (inst.active) ...<Widget>[
                          const SizedBox(width: 5),
                          Container(
                            width: 5.5,
                            height: 5.5,
                            decoration: const BoxDecoration(
                              color: ObsidianColors.quotaHealthyStart,
                              shape: BoxShape.circle,
                            ),
                          ),
                        ],
                      ],
                    ),
                    const SizedBox(height: 2),
                    Text(
                      inst.plan ??
                          (inst.loggedIn
                              ? inst.defaultModel
                              : localizedReadiness(inst.readiness, zh: zh)),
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
              const SizedBox(width: 8),
              // Quota bar or status
              Expanded(
                flex: 34,
                child: remaining != null
                    ? Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: <Widget>[
                          Row(
                            mainAxisAlignment: MainAxisAlignment.spaceBetween,
                            children: <Widget>[
                              Text(
                                '${remaining.round()}%',
                                style: TextStyle(
                                  color: barColor,
                                  fontSize: 11.5,
                                  fontWeight: FontWeight.w700,
                                  fontFeatures: tabularDigits,
                                ),
                              ),
                              if (resetStr.isNotEmpty)
                                Text(
                                  resetStr,
                                  style: const TextStyle(
                                    color: ObsidianColors.textMuted,
                                    fontSize: 10,
                                    fontFeatures: tabularDigits,
                                  ),
                                ),
                            ],
                          ),
                          const SizedBox(height: 4),
                          ClipRRect(
                            borderRadius: BorderRadius.circular(999),
                            child: LinearProgressIndicator(
                              value: (remaining / 100.0).clamp(0.0, 1.0),
                              minHeight: 4.5,
                              backgroundColor: ObsidianColors.quotaTrack,
                              valueColor: AlwaysStoppedAnimation<Color>(
                                barColor,
                              ),
                            ),
                          ),
                        ],
                      )
                    : Align(
                        alignment: Alignment.centerLeft,
                        child: Text(
                          inst.loggedIn
                              ? '${formatCompactTokens(inst.tokens30d)} · ${formatUsd(inst.cost30dUsd)}'
                              : (zh ? '待登录' : 'Sign in'),
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: TextStyle(
                            color: inst.loggedIn
                                ? ObsidianColors.textSecondary
                                : ObsidianColors.textMuted,
                            fontSize: 11,
                            fontFeatures: tabularDigits,
                          ),
                        ),
                      ),
              ),
              const SizedBox(width: 8),
              Column(
                crossAxisAlignment: CrossAxisAlignment.end,
                children: <Widget>[
                  Text(
                    formatUsd(inst.cost30dUsd, compactLarge: true),
                    style: const TextStyle(
                      color: ObsidianColors.textPrimary,
                      fontSize: 12,
                      fontWeight: FontWeight.w600,
                      fontFeatures: tabularDigits,
                    ),
                  ),
                  Text(
                    formatCompactTokens(inst.tokens30d),
                    style: const TextStyle(
                      color: ObsidianColors.textMuted,
                      fontSize: 10,
                      fontFeatures: tabularDigits,
                    ),
                  ),
                ],
              ),
              const SizedBox(width: 6),
              Tooltip(
                message: zh ? '在 Web 打开此实例' : 'Open instance in Web',
                child: InkWell(
                  onTap: widget.onOpenWeb,
                  borderRadius: BorderRadius.circular(8),
                  child: const Padding(
                    padding: EdgeInsets.all(5),
                    child: Icon(
                      Icons.open_in_new_rounded,
                      size: 13.5,
                      color: ObsidianColors.textSecondary,
                    ),
                  ),
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

class _KpiColumn extends StatelessWidget {
  const _KpiColumn({
    required this.label,
    required this.value,
    this.accent = false,
  });

  final String label;
  final String value;
  final bool accent;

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
            fontSize: 10.2,
          ),
        ),
        const SizedBox(height: 3),
        Text(
          value,
          maxLines: 1,
          overflow: TextOverflow.ellipsis,
          style: TextStyle(
            color: accent
                ? ObsidianColors.quotaHealthyStart
                : ObsidianColors.textPrimary,
            fontSize: 15,
            fontWeight: FontWeight.w700,
            fontFeatures: tabularDigits,
          ),
        ),
      ],
    );
  }
}

class _InlineLinkButton extends StatelessWidget {
  const _InlineLinkButton({required this.label, required this.onTap});

  final String label;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    return GestureDetector(
      onTap: onTap,
      child: MouseRegion(
        cursor: SystemMouseCursors.click,
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            Text(
              label,
              style: const TextStyle(
                color: ObsidianColors.textSecondary,
                fontSize: 11,
                fontWeight: FontWeight.w500,
              ),
            ),
            const SizedBox(width: 3),
            const Icon(
              Icons.open_in_new_rounded,
              size: 11.5,
              color: ObsidianColors.textSecondary,
            ),
          ],
        ),
      ),
    );
  }
}
