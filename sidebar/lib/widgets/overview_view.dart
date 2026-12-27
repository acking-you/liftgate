import 'package:material_ui/material_ui.dart';

import '../models/sidebar_models.dart';
import '../state/sidebar_controller.dart';
import '../theme/brand_icons.dart';
import '../theme/obsidian_theme.dart';
import 'panel_button.dart';
import 'usage_section.dart';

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
          if (!snapshot.gateway.connected)
            _buildOfflineBanner(zh)
          else ...[
            UsageCounters(usage: overview, zh: zh),
            const SizedBox(height: 12),
            Row(
              children: [
                Expanded(
                  child: Wrap(
                    spacing: 8,
                    crossAxisAlignment: WrapCrossAlignment.center,
                    children: [
                      Text(
                        zh ? '账号实例' : 'Account Instances',
                        style: const TextStyle(
                          color: ObsidianColors.textPrimary,
                          fontSize: 13.5,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                      Text(
                        zh
                            ? '${overview.loggedInCount} 已登录 / ${overview.totalCount} 总计'
                            : '${overview.loggedInCount} ready / ${overview.totalCount} total',
                        style: const TextStyle(
                          color: ObsidianColors.textMuted,
                          fontSize: 11,
                          fontFeatures: tabularDigits,
                        ),
                      ),
                    ],
                  ),
                ),
                PanelButton(
                  onTap: () => controller.openWebRoute('/providers'),
                  child: Text(zh ? '在 Web 管理' : 'Manage in Web'),
                ),
              ],
            ),
            const SizedBox(height: 8),
            if (instances.isEmpty) _buildEmptyInstances(zh),
            for (final inst in instances) ...[
              _InstanceRowCard(
                instance: inst,
                zh: zh,
                onOpenDetail: () => controller.selectInstance(inst.id),
                onOpenWeb: () =>
                    controller.openWebRoute('/providers/${inst.id}'),
              ),
              const SizedBox(height: 7),
            ],
            const SizedBox(height: 10),
            UsageSection(usage: overview, controller: controller),
          ],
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
              zh ? '暂无已登录的账号实例。可前往 Web 控制台添加或登录。' : 'No signed-in instances yet. Open the Web Dashboard to add or log in.',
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
                                Flexible(
                                  child: Text(
                                    resetStr,
                                    maxLines: 1,
                                    overflow: TextOverflow.ellipsis,
                                    style: const TextStyle(
                                      color: ObsidianColors.textMuted,
                                      fontSize: 10,
                                      fontFeatures: tabularDigits,
                                    ),
                                  ),
                                ),
                            ],
                          ),
                          const SizedBox(height: 4),
                          QuotaBar(remaining: remaining, color: barColor),
                        ],
                      )
                    : Align(
                        alignment: Alignment.centerLeft,
                        child: Text(
                          inst.quotaMessage(zh) ??
                              (inst.loggedIn
                                  ? (zh ? '暂无配额' : 'No quota data')
                                  : localizedReadiness(inst.readiness, zh: zh)),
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
