import 'package:material_ui/material_ui.dart';

import '../../theme/desktop_theme.dart';
import '../../ui/panel_button.dart';

import 'gateway_controller.dart';

class ConnectionView extends StatelessWidget {
  const ConnectionView({super.key, required this.gateway, this.onUseLocal});
  final GatewayController gateway;
  final VoidCallback? onUseLocal;
  @override
  Widget build(BuildContext context) {
    final c = gateway;
    final zh = c.zh;
    final g = c.snapshot?.gateway;
    final denied = g?.error == 'access_denied';
    final busy =
        (g == null && c.error == null) ||
        c.startingGateway ||
        g?.starting == true;
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 55),
      child: Column(
        spacing: 12,
        children: [
          if (busy)
            const SizedBox.square(
              dimension: 18,
              child: CircularProgressIndicator(strokeWidth: 2),
            ),
          Text(
            c.error ??
                (busy
                    ? (zh ? '正在连接网关…' : 'Connecting…')
                    : denied
                    ? (zh ? '请检查配对或登录状态' : 'Check pairing or sign-in')
                    : (zh ? '网关离线' : 'Gateway offline')),
            style: context.title,
          ),
          if (!busy)
            PanelButton(
              emphasized: true,
              onTap: g?.canStart == true
                  ? c.startLocalGateway
                  : () => c.refresh(),
              child: Text(
                g?.canStart == true
                    ? (zh ? '启动本机网关' : 'Start local gateway')
                    : (zh ? '重试' : 'Retry'),
              ),
            ),
          if (c.error != null && onUseLocal != null)
            PanelButton(
              onTap: onUseLocal,
              child: Text(zh ? '切换到本机' : 'Use local gateway'),
            ),
        ],
      ),
    );
  }
}
