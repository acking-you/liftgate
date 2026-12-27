import 'package:material_ui/material_ui.dart';

import '../models/sidebar_models.dart';
import '../state/sidebar_controller.dart';
import '../theme/obsidian_theme.dart';
import 'panel_button.dart';

/// Quick popover giving 1-click access to authenticated Liftgate Web Dashboard views
/// and switching between Local and saved Remote gateways.
class WebLinksPopover extends StatelessWidget {
  const WebLinksPopover({super.key, required this.controller});

  final SidebarController controller;

  @override
  Widget build(BuildContext context) {
    final zh = controller.zh;
    final snap = controller.snapshot;
    final links = snap?.webLinks ?? const <SidebarWebLink>[];
    final targets =
        snap?.gateway.availableTargets ?? const <SidebarTargetOption>[];

    return PanelPopover(
      icon: Icons.language_rounded,
      title: zh ? '打开 Web 控制台' : 'Open Liftgate Web',
      close: controller.closeOverlays,
      children: [
        Wrap(
          spacing: 7,
          runSpacing: 7,
          children: [
            for (final link in links)
              PanelButton(
                onTap: () => controller.openWebRoute(link.route),
                child: Row(
                  mainAxisSize: MainAxisSize.min,
                  spacing: 6,
                  children: [
                    Icon(_iconForLink(link.id), size: 13),
                    Flexible(child: Text(link.label(zh: zh))),
                    const Icon(Icons.arrow_outward_rounded, size: 11),
                  ],
                ),
              ),
          ],
        ),
        if (targets.length > 1 ||
            targets.any((t) => !t.selected) ||
            controller.prefs.targetOverride != null) ...[
          const Divider(height: 22, color: ObsidianColors.borderSubtle),
          Text(
            zh ? '切换网关' : 'Gateway',
            style: const TextStyle(
              color: ObsidianColors.textSecondary,
              fontSize: 11.5,
            ),
          ),
          if (controller.prefs.targetOverride != null)
            TextButton(
              onPressed: () => controller.switchGatewayTarget(null),
              child: Text(
                zh
                    ? '跟随启动参数或 CLI 默认网关'
                    : 'Follow launch options or CLI default',
              ),
            ),
          for (final target in targets)
            Padding(
              padding: const EdgeInsets.only(top: 6),
              child: PanelButton(
                onTap: target.selected
                    ? controller.closeOverlays
                    : () => controller.switchGatewayTarget(target.id),
                selected: target.selected,
                tooltip: '${target.label} · ${target.address}',
                child: Row(
                  spacing: 8,
                  children: [
                    Icon(
                      target.isRemote
                          ? Icons.dns_rounded
                          : Icons.computer_rounded,
                      size: 14,
                    ),
                    Expanded(
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: [
                          Text(
                            target.label,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                          ),
                          Text(
                            target.address,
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
                    if (target.selected)
                      const Icon(
                        Icons.check_circle_rounded,
                        size: 14,
                        color: ObsidianColors.quotaHealthyStart,
                      ),
                  ],
                ),
              ),
            ),
        ],
      ],
    );
  }

  static IconData _iconForLink(String id) {
    return switch (id) {
      'overview' => Icons.dashboard_rounded,
      'usage' => Icons.attach_money_rounded,
      'providers' => Icons.hub_rounded,
      'accounts' => Icons.people_alt_rounded,
      'routing' => Icons.alt_route_rounded,
      'live' => Icons.bolt_rounded,
      'sessions' => Icons.layers_rounded,
      'chat' => Icons.chat_bubble_outline_rounded,
      _ => Icons.open_in_new_rounded,
    };
  }
}
