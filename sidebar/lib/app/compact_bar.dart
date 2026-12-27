import 'package:material_ui/material_ui.dart';

import '../config/sidebar_config.dart';
import '../features/gateway/format.dart';
import '../theme/brand_icons.dart';
import '../theme/desktop_theme.dart';
import '../ui/panel_button.dart';
import '../platform/window_move.dart';

import 'sidebar_controller.dart';

class CollapsedBar extends StatelessWidget {
  const CollapsedBar({super.key, required this.controller});
  final SidebarController controller;
  @override
  Widget build(BuildContext context) {
    final zh = controller.zh;
    final snap = controller.gateway.snapshot;
    final gateway = snap?.gateway;
    final quota = gateway?.connected == true
        ? snap?.overview.primaryQuota
        : null;
    final top = controller.resolvedPlacement == DockPlacement.top;
    final task = controller.desktop.summary;
    final status = task.isNotEmpty
        ? task
        : switch (gateway?.connected) {
            null => controller.gateway.error ?? (zh ? '连接中…' : 'Connecting…'),
            false when gateway!.starting => zh ? '启动中…' : 'Starting…',
            false when gateway!.error == 'access_denied' =>
              zh ? '需授权' : 'Sign in',
            false => zh ? '离线' : 'Offline',
            true when quota != null => '${quota.remainingPct.round()}%',
            _ => '${snap!.overview.loggedInCount}/${snap.overview.totalCount}',
          };
    final reset = formatResetCountdown(quota?.resetsAtUnixMs, zh: zh);
    final name = task.isNotEmpty
        ? (zh ? '文件' : 'Files')
        : quota?.displayName ?? 'Liftgate';
    final label = name.startsWith('Google Antigravity') ? 'Antigravity' : name;
    final tip = [
      name,
      if (quota != null) shortMeterTitle(quota, zh: zh),
      status,
      if (reset.isNotEmpty) reset,
      zh ? '展开侧边栏' : 'Expand sidebar',
    ].join(' · ');
    // A Flutter tooltip is clipped to this 34-point window. Keep the full
    // description available to assistive technology without a floating overlay.
    return Row(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Expanded(
          child: MoveHandle(
            mover: controller.mover,
            child: Semantics(
              label: tip,
              excludeSemantics: true,
              button: true,
              onTap: task.isEmpty
                  ? controller.toggleExpanded
                  : controller.openFiles,
              child: PanelButton(
                onTap: task.isEmpty
                    ? controller.toggleExpanded
                    : controller.openFiles,
                padding: const EdgeInsets.only(left: 10, right: 6),
                child: Row(
                  spacing: 6,
                  children: [
                    BrandIcon(
                      brandKey: quota?.brandKey ?? 'liftgate',
                      size: 16,
                    ),
                    Expanded(
                      child: Text(
                        label,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: context.body.copyWith(
                          fontWeight: FontWeight.w500,
                        ),
                      ),
                    ),
                    ConstrainedBox(
                      constraints: const BoxConstraints(maxWidth: 65),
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
                    (top ? SymbolIcon.down : SymbolIcon.up).icon(
                      context,
                      size: 11,
                    ),
                  ],
                ),
              ),
            ),
          ),
        ),
        const VerticalDivider(width: 1, indent: 10, endIndent: 10),
        SizedBox(
          width: 31,
          child: Semantics(
            label: zh ? '隐藏悬浮条' : 'Hide compact bar',
            child: PanelButton(
              onTap: () => controller.setShowCompactBar(false),
              padding: EdgeInsets.zero,
              child: Center(child: SymbolIcon.close.icon(context, size: 12)),
            ),
          ),
        ),
      ],
    );
  }
}
