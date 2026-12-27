import 'package:material_ui/material_ui.dart';

import '../models/sidebar_models.dart';
import '../state/sidebar_controller.dart';
import '../theme/brand_icons.dart';
import '../theme/obsidian_theme.dart';

class CollapsedBarPill extends StatelessWidget {
  const CollapsedBarPill({
    super.key,
    required this.controller,
    required this.onTap,
    this.isAttachedFooter = false,
  });

  final SidebarController controller;
  final VoidCallback onTap;
  final bool isAttachedFooter;

  @override
  Widget build(BuildContext context) {
    final zh = controller.zh;
    final snap = controller.snapshot;
    final quota = snap?.overview.primaryQuota;
    final top = controller.resolvedPlacement == DockPlacement.top;
    final expand = zh ? '展开侧边栏' : 'Expand sidebar';
    final collapse = zh ? '收起侧边栏' : 'Collapse sidebar';
    String title = 'Liftgate';
    String subtitle;
    Widget leading = const BrandIcon(brandKey: 'liftgate', size: 16);

    if (controller.ffiError != null) {
      leading = const Icon(
        Icons.error_outline_rounded,
        color: ObsidianColors.quotaCritical,
        size: 16,
      );
      subtitle = zh ? '加载失败' : 'Load failed';
    } else if (snap == null) {
      subtitle = zh ? '连接中…' : 'Loading…';
    } else if (!snap.gateway.connected) {
      final denied = snap.gateway.error == 'access_denied';
      leading = Icon(
        denied ? Icons.lock_outline_rounded : Icons.cloud_off_rounded,
        size: 16,
        color: ObsidianColors.quotaWarn,
      );
      subtitle = snap.gateway.starting
          ? (zh ? '启动中' : 'Starting')
          : denied
          ? (zh ? '需授权' : 'Sign in')
          : (zh ? '离线' : 'Offline');
    } else if (quota != null) {
      title =
          '${shortMeterTitle(quota, zh: zh)} ${quota.remainingPct.round()}%';
      final reset = formatResetCountdown(
        quota.resetsAtUnixMs,
        zh: zh,
        compact: true,
      );
      subtitle = reset.isEmpty ? quota.displayName : reset;
      leading = Row(
        mainAxisSize: MainAxisSize.min,
        spacing: 7,
        children: [
          BrandIcon(brandKey: quota.brandKey, size: 14),
          SizedBox.square(
            dimension: 12,
            child: CircularProgressIndicator(
              value: (quota.remainingPct / 100).clamp(0, 1),
              strokeWidth: 2.2,
              color: ObsidianColors.quotaColorForRemaining(
                quota.remainingPct,
                blocked: quota.blocked,
              ),
              backgroundColor: ObsidianColors.quotaTrack,
            ),
          ),
        ],
      );
    } else {
      final count = snap.overview.loggedInCount;
      title = zh ? '$count 个实例就绪' : '$count ready';
      subtitle = formatUsd(snap.overview.cost30dUsd, compactLarge: true);
    }

    return Tooltip(
      message: [
        if (quota != null) quota.displayName,
        if (snap != null) snap.gateway.targetName,
        isAttachedFooter ? collapse : expand,
      ].join(' · '),
      child: TextButton(
        onPressed: onTap,
        style: TextButton.styleFrom(
          padding: const EdgeInsets.symmetric(horizontal: 12),
          minimumSize: const Size(0, 36),
          tapTargetSize: MaterialTapTargetSize.shrinkWrap,
          foregroundColor: ObsidianColors.textPrimary,
          backgroundColor: ObsidianColors.pillBackground,
          side: const BorderSide(color: ObsidianColors.borderMedium),
          shape: const StadiumBorder(),
          textStyle: Theme.of(context).textTheme.bodyMedium?.copyWith(
            fontSize: 12.5,
            fontWeight: FontWeight.w600,
            fontFeatures: tabularDigits,
          ),
        ),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          spacing: 7,
          children: [
            leading,
            Flexible(
              flex: 3,
              child: Text(title, maxLines: 1, overflow: TextOverflow.ellipsis),
            ),
            if (subtitle.isNotEmpty)
              Flexible(
                flex: 2,
                child: Text(
                  subtitle,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: const TextStyle(
                    color: ObsidianColors.textSecondary,
                    fontSize: 11.8,
                    fontWeight: FontWeight.w500,
                  ),
                ),
              ),
            if (!isAttachedFooter)
              Icon(
                top
                    ? Icons.keyboard_arrow_down_rounded
                    : Icons.keyboard_arrow_up_rounded,
                size: 16,
                color: ObsidianColors.textSecondary,
              ),
          ],
        ),
      ),
    );
  }
}
