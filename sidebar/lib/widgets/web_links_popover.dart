import 'package:material_ui/material_ui.dart';

import '../models/sidebar_models.dart';
import '../state/sidebar_controller.dart';
import '../theme/obsidian_theme.dart';

/// Quick popover giving 1-click access to authenticated Liftgate Web Dashboard views
/// and switching between Local and saved Remote gateways.
class WebLinksPopover extends StatelessWidget {
  const WebLinksPopover({
    super.key,
    required this.controller,
  });

  final SidebarController controller;

  @override
  Widget build(BuildContext context) {
    final zh = controller.zh;
    final snap = controller.snapshot;
    final links = snap?.webLinks ?? const <SidebarWebLink>[];
    final targets = snap?.gateway.availableTargets ?? const <SidebarTargetOption>[];

    return Container(
      width: 312,
      padding: const EdgeInsets.all(14),
      decoration: BoxDecoration(
        color: const Color(0xFA14161D),
        borderRadius: BorderRadius.circular(16),
        border: Border.all(color: ObsidianColors.borderMedium, width: 0.9),
        boxShadow: <BoxShadow>[
          BoxShadow(
            color: Colors.black.withValues(alpha: 0.6),
            blurRadius: 24,
            offset: const Offset(0, 10),
          ),
        ],
      ),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: <Widget>[
          Row(
            children: <Widget>[
              const Icon(
                Icons.language_rounded,
                size: 14,
                color: ObsidianColors.quotaHealthyStart,
              ),
              const SizedBox(width: 7),
              Text(
                zh ? '快捷跳转 Web 控制台' : 'Open Liftgate Web Dashboard',
                style: const TextStyle(
                  color: ObsidianColors.textPrimary,
                  fontSize: 12.5,
                  fontWeight: FontWeight.w600,
                ),
              ),
              const Spacer(),
              GestureDetector(
                onTap: controller.closeOverlays,
                child: const MouseRegion(
                  cursor: SystemMouseCursors.click,
                  child: Icon(
                    Icons.close_rounded,
                    size: 15,
                    color: ObsidianColors.textMuted,
                  ),
                ),
              ),
            ],
          ),
          const SizedBox(height: 10),
          Wrap(
            spacing: 7,
            runSpacing: 7,
            children: <Widget>[
              for (final link in links)
                _WebLinkTile(
                  icon: _iconForLink(link.id),
                  label: link.label(zh: zh),
                  onTap: () => controller.openWebRoute(link.route),
                ),
            ],
          ),
          if (targets.length > 1) ...<Widget>[
            const SizedBox(height: 12),
            Container(height: 1, color: ObsidianColors.borderSubtle),
            const SizedBox(height: 10),
            Text(
              zh ? '切换网关目标' : 'Gateway Target',
              style: const TextStyle(
                color: ObsidianColors.textSecondary,
                fontSize: 11,
                fontWeight: FontWeight.w600,
              ),
            ),
            const SizedBox(height: 7),
            for (final target in targets)
              _TargetTile(
                target: target,
                onTap: () => controller.switchGatewayTarget(target.id),
              ),
          ],
        ],
      ),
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

class _WebLinkTile extends StatefulWidget {
  const _WebLinkTile({
    required this.icon,
    required this.label,
    required this.onTap,
  });

  final IconData icon;
  final String label;
  final VoidCallback onTap;

  @override
  State<_WebLinkTile> createState() => _WebLinkTileState();
}

class _WebLinkTileState extends State<_WebLinkTile> {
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
          duration: const Duration(milliseconds: 110),
          width: 137,
          padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
          decoration: BoxDecoration(
            color: _hovered
                ? ObsidianColors.chipActive
                : ObsidianColors.cardSurface,
            borderRadius: BorderRadius.circular(10),
            border: Border.all(
              color: _hovered
                  ? ObsidianColors.borderActive
                  : ObsidianColors.borderSubtle,
              width: 0.8,
            ),
          ),
          child: Row(
            children: <Widget>[
              Icon(
                widget.icon,
                size: 13.5,
                color: _hovered
                    ? ObsidianColors.quotaHealthyStart
                    : ObsidianColors.textSecondary,
              ),
              const SizedBox(width: 7),
              Expanded(
                child: Text(
                  widget.label,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: const TextStyle(
                    color: ObsidianColors.textPrimary,
                    fontSize: 11.8,
                    fontWeight: FontWeight.w500,
                  ),
                ),
              ),
              const Icon(
                Icons.arrow_outward_rounded,
                size: 11,
                color: ObsidianColors.textMuted,
              ),
            ],
          ),
        ),
      ),
    );
  }
}

class _TargetTile extends StatelessWidget {
  const _TargetTile({
    required this.target,
    required this.onTap,
  });

  final SidebarTargetOption target;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    return GestureDetector(
      onTap: onTap,
      child: MouseRegion(
        cursor: SystemMouseCursors.click,
        child: Container(
          margin: const EdgeInsets.only(bottom: 5),
          padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 7),
          decoration: BoxDecoration(
            color: target.selected
                ? ObsidianColors.chipActive
                : ObsidianColors.cardSurface,
            borderRadius: BorderRadius.circular(10),
            border: Border.all(
              color: target.selected
                  ? ObsidianColors.quotaHealthyStart.withValues(alpha: 0.5)
                  : ObsidianColors.borderSubtle,
              width: 0.8,
            ),
          ),
          child: Row(
            children: <Widget>[
              Icon(
                target.isRemote ? Icons.dns_rounded : Icons.computer_rounded,
                size: 13,
                color: target.selected
                    ? ObsidianColors.quotaHealthyStart
                    : ObsidianColors.textSecondary,
              ),
              const SizedBox(width: 8),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: <Widget>[
                    Text(
                      target.label,
                      style: const TextStyle(
                        color: ObsidianColors.textPrimary,
                        fontSize: 11.8,
                        fontWeight: FontWeight.w600,
                      ),
                    ),
                    Text(
                      target.address,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: const TextStyle(
                        color: ObsidianColors.textMuted,
                        fontSize: 10,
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
    );
  }
}
