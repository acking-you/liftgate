import 'package:material_ui/material_ui.dart';

import '../../theme/desktop_theme.dart';
import '../../ui/panel_button.dart';
import '../../ui/panel_row.dart';

import 'snapshot.dart';

class GatewayView extends StatelessWidget {
  const GatewayView({
    super.key,
    required this.zh,
    required this.hasOverride,
    required this.snapshot,
    required this.onBack,
    required this.onSwitch,
    required this.onOpen,
  });
  final bool zh, hasOverride;
  final SidebarSnapshot? snapshot;
  final VoidCallback onBack;
  final ValueChanged<String?> onSwitch;
  final ValueChanged<String> onOpen;

  @override
  Widget build(BuildContext context) {
    final snap = snapshot;
    final targets = snap?.gateway.availableTargets;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (targets != null && targets.isNotEmpty) ...[
          SectionLabel(zh ? '切换网关' : 'Switch gateway'),
          for (final target in targets)
            PanelRow(
              onTap: target.selected ? onBack : () => onSwitch(target.id),
              tooltip: target.address,
              title: target.label,
              subtitle: target.address == target.label ? null : target.address,
              trailing: target.selected
                  ? SymbolIcon.check.icon(
                      context,
                      color: context.colors.primary,
                    )
                  : null,
            ),
        ],
        if (hasOverride)
          PanelButton(
            onTap: () => onSwitch(null),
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
            PanelRow(
              title: link.label(zh: zh),
              onTap: () => onOpen(link.route),
              trailing: SymbolIcon.web.icon(context, size: 14),
            ),
        ],
        if (snap == null && !hasOverride)
          Text(zh ? '网关信息暂不可用' : 'Gateway unavailable', style: context.caption),
      ],
    );
  }
}
