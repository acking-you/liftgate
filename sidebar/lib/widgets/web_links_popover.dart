import 'package:material_ui/material_ui.dart';

import '../state/sidebar_controller.dart';
import '../theme/desktop_theme.dart';
import 'panel_button.dart';

class GatewayView extends StatelessWidget {
  const GatewayView({super.key, required this.controller});
  final SidebarController controller;
  @override
  Widget build(BuildContext context) {
    final c = controller;
    final zh = c.zh;
    final snap = c.snapshot;
    final targets = snap?.gateway.availableTargets;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (targets != null && targets.isNotEmpty) ...[
          SectionLabel(zh ? '切换网关' : 'Switch gateway'),
          for (final target in targets)
            PanelButton(
              onTap: target.selected
                  ? c.back
                  : () => c.switchGatewayTarget(target.id),
              tooltip: target.address,
              child: Row(
                spacing: 8,
                children: [
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Text(
                          target.label,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                        ),
                        if (target.address != target.label)
                          Text(
                            target.address,
                            style: context.caption,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                          ),
                      ],
                    ),
                  ),
                  if (target.selected)
                    SymbolIcon.check.icon(
                      context,
                      color: context.colors.primary,
                    ),
                ],
              ),
            ),
        ],
        if (c.prefs.targetOverride != null)
          PanelButton(
            onTap: () => c.switchGatewayTarget(null),
            child: Text(
              zh ? '恢复启动时的网关' : 'Use the launch default',
              style: context.body.copyWith(color: context.colors.primary),
            ),
          ),
        if (snap != null && snap.webLinks.isNotEmpty) ...[
          const SizedBox(height: 8),
          const Divider(),
          SectionLabel(zh ? '在浏览器中打开' : 'Open in browser'),
          for (final link in snap.webLinks)
            PanelButton(
              onTap: () => c.openWebRoute(link.route),
              child: Row(
                children: [
                  Expanded(child: Text(link.label(zh: zh))),
                  SymbolIcon.web.icon(context, size: 14),
                ],
              ),
            ),
        ],
        if (snap == null && c.prefs.targetOverride == null)
          Text(zh ? '网关信息暂不可用' : 'Gateway unavailable', style: context.caption),
      ],
    );
  }
}
