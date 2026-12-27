import 'package:material_ui/material_ui.dart';

import '../models/sidebar_models.dart';
import '../state/sidebar_controller.dart';
import '../theme/brand_icons.dart';
import '../theme/desktop_theme.dart';
import 'panel_button.dart';

class CollapsedBar extends StatelessWidget {
  const CollapsedBar({super.key, required this.controller});
  final SidebarController controller;
  @override
  Widget build(BuildContext context) {
    final zh = controller.zh;
    final snap = controller.snapshot;
    final gateway = snap?.gateway;
    final quota = gateway?.connected == true
        ? snap?.overview.primaryQuota
        : null;
    final top = controller.resolvedPlacement == DockPlacement.top;
    final status = switch (gateway?.connected) {
      null => controller.ffiError ?? (zh ? '连接中…' : 'Connecting…'),
      false when gateway!.starting => zh ? '启动中…' : 'Starting…',
      false when gateway!.error == 'access_denied' => zh ? '需授权' : 'Sign in',
      false => zh ? '离线' : 'Offline',
      true when quota != null => '${quota.remainingPct.round()}%',
      _ => '${snap!.overview.loggedInCount}/${snap.overview.totalCount}',
    };
    final reset = formatResetCountdown(quota?.resetsAtUnixMs, zh: zh);
    final label = quota?.displayName ?? 'Liftgate';
    final tip = [
      label,
      if (quota != null) shortMeterTitle(quota, zh: zh),
      status,
      if (reset.isNotEmpty) reset,
      zh ? '展开侧边栏' : 'Expand sidebar',
    ].join(' · ');
    return PanelButton(
      tooltip: tip,
      onTap: controller.toggleExpanded,
      padding: const EdgeInsets.symmetric(horizontal: 12),
      child: Row(
        spacing: 7,
        children: [
          BrandIcon(brandKey: quota?.brandKey ?? 'liftgate', size: 16),
          Expanded(
            child: Text(
              label,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: context.body.copyWith(fontWeight: FontWeight.w500),
            ),
          ),
          ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 80),
            child: Text(
              status,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: context.caption.copyWith(
                fontFeatures: tabularDigits,
                fontWeight: FontWeight.w600,
                color: gateway?.connected == false
                    ? context.warning
                    : context.meterColor(
                        quota?.remainingPct,
                        blocked: quota?.blocked ?? false,
                      ),
              ),
            ),
          ),
          (top ? SymbolIcon.down : SymbolIcon.up).icon(context, size: 13),
        ],
      ),
    );
  }
}
