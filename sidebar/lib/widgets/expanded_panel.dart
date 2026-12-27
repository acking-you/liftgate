import 'package:material_ui/material_ui.dart';

import '../models/sidebar_models.dart';
import '../state/sidebar_controller.dart';
import '../theme/brand_icons.dart';
import '../theme/desktop_theme.dart';
import 'overview_view.dart';
import 'panel_button.dart';
import 'provider_detail_view.dart';
import 'settings_sheet.dart';
import 'usage_section.dart';
import 'web_links_popover.dart';

class ExpandedPanel extends StatefulWidget {
  const ExpandedPanel({super.key, required this.controller, this.onHeight});
  final SidebarController controller;
  final ValueChanged<double>? onHeight;
  @override
  State<ExpandedPanel> createState() => _ExpandedPanelState();
}

class _ExpandedPanelState extends State<ExpandedPanel> {
  final _viewport = GlobalKey();
  final _body = GlobalKey();

  void _measure(Duration _) {
    if (!mounted) return;
    final body = _body.currentContext?.size;
    final viewport = _viewport.currentContext?.size;
    if (body == null || viewport == null) return;
    widget.onHeight?.call(context.size!.height - viewport.height + body.height);
  }

  @override
  Widget build(BuildContext context) {
    if (widget.onHeight != null) {
      WidgetsBinding.instance.addPostFrameCallback(_measure);
    }
    final c = widget.controller;
    final zh = c.zh;
    final snap = c.snapshot;
    final selected = c.selectedInstance;
    final page = c.page;
    final top = c.resolvedPlacement == DockPlacement.top;
    final home = page == PanelPage.accounts;
    final name = switch (page) {
      PanelPage.settings => zh ? '设置' : 'Settings',
      PanelPage.gateway => zh ? '网关与控制台' : 'Gateway & dashboard',
      PanelPage.usage => selected?.displayName ?? (zh ? '用量' : 'Usage'),
      PanelPage.accounts => selected?.displayName ?? 'Liftgate',
    };
    final collapse = zh ? '收起侧边栏' : 'Collapse sidebar';
    final subpage = !home || selected != null;
    final toolbar = Padding(
      padding: const EdgeInsets.fromLTRB(8, 8, 8, 6),
      child: Row(
        children: [
          if (subpage) Command(SymbolIcon.back, zh ? '返回' : 'Back', c.back),
          Expanded(
            child: PanelButton(
              onTap: c.toggleExpanded,
              tooltip: collapse,
              padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 6),
              child: Row(
                spacing: 7,
                children: [
                  if (home || (page == PanelPage.usage && selected != null))
                    BrandIcon(
                      brandKey: selected?.brandKey ?? 'liftgate',
                      size: selected == null ? 26 : 20,
                    ),
                  Flexible(
                    child: Text(
                      name,
                      style: context.title.copyWith(
                        fontSize: selected == null && home ? 14 : null,
                      ),
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                    ),
                  ),
                  if (top) SymbolIcon.up.icon(context, size: 12),
                ],
              ),
            ),
          ),
          if (home) ...[
            Command(
              SymbolIcon.refresh,
              zh ? '刷新配额' : 'Refresh quota',
              () => c.refresh(forceQuota: true),
              busy: c.refreshingQuota,
            ),
            Command(
              c.prefs.pinned ? SymbolIcon.pinned : SymbolIcon.pin,
              c.prefs.pinned
                  ? (zh ? '取消固定' : 'Unpin')
                  : (zh ? '固定面板' : 'Pin panel'),
              c.togglePinned,
              active: c.prefs.pinned,
            ),
            Command(
              SymbolIcon.settings,
              zh ? '设置' : 'Settings',
              () => c.showPage(PanelPage.settings),
            ),
          ],
        ],
      ),
    );
    final content = switch (page) {
      PanelPage.settings => SettingsSheet(controller: c),
      PanelPage.gateway => GatewayView(controller: c),
      PanelPage.usage when snap != null && snap.gateway.connected =>
        UsageSection(usage: selected ?? snap.overview, controller: c),
      _ when snap == null || !snap.gateway.connected => _Connection(
        controller: c,
      ),
      _ when selected != null => ProviderDetailView(
        controller: c,
        instance: selected,
      ),
      _ => OverviewView(controller: c, snapshot: snap),
    };
    return Column(
      children: [
        GestureDetector(
          behavior: HitTestBehavior.opaque,
          excludeFromSemantics: true,
          onTap: c.toggleExpanded,
          child: toolbar,
        ),
        Expanded(
          child: SizedBox.expand(
            key: _viewport,
            child: SingleChildScrollView(
              key: PageStorageKey((page, selected?.id, snap?.gateway.baseUrl)),
              child: Padding(
                key: _body,
                padding: const EdgeInsets.fromLTRB(8, 0, 8, 10),
                child: content,
              ),
            ),
          ),
        ),
        const Divider(),
        GestureDetector(
          behavior: HitTestBehavior.opaque,
          excludeFromSemantics: true,
          onTap: c.toggleExpanded,
          child: Padding(
            padding: const EdgeInsets.symmetric(horizontal: 7, vertical: 5),
            child: Row(
              children: [
                Expanded(
                  child: PanelButton(
                    onTap: () => c.showPage(
                      page == PanelPage.gateway
                          ? PanelPage.accounts
                          : PanelPage.gateway,
                    ),
                    tooltip: zh
                        ? '切换网关或打开控制台'
                        : 'Switch gateway or open dashboard',
                    child: Row(
                      mainAxisSize: MainAxisSize.min,
                      spacing: 6,
                      children: [
                        DecoratedBox(
                          decoration: BoxDecoration(
                            shape: BoxShape.circle,
                            color: snap == null
                                ? context.colors.onSurfaceVariant
                                : snap.gateway.connected
                                ? context.online
                                : context.warning,
                          ),
                          child: const SizedBox.square(dimension: 6),
                        ),
                        Flexible(
                          child: Text(
                            snap?.gateway.targetName ?? (zh ? '网关' : 'Gateway'),
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: context.caption.copyWith(
                              color: context.colors.onSurface,
                            ),
                          ),
                        ),
                        SymbolIcon.down.icon(context, size: 11),
                      ],
                    ),
                  ),
                ),
                Expanded(
                  flex: top ? 1 : 2,
                  child: PanelButton(
                    onTap: c.toggleExpanded,
                    tooltip: c.toastMessage ?? collapse,
                    child: Row(
                      mainAxisAlignment: MainAxisAlignment.end,
                      spacing: 8,
                      children: [
                        Flexible(
                          child: Text(
                            c.toastMessage ??
                                (snap == null
                                    ? ''
                                    : (zh
                                          ? '${formatClockHm(snap.generatedAtUnixMs)} 更新'
                                          : 'Updated ${formatClockHm(snap.generatedAtUnixMs)}')),
                            style: context.caption,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                          ),
                        ),
                        if (!top) SymbolIcon.down.icon(context, size: 13),
                      ],
                    ),
                  ),
                ),
              ],
            ),
          ),
        ),
      ],
    );
  }
}

class _Connection extends StatelessWidget {
  const _Connection({required this.controller});
  final SidebarController controller;
  @override
  Widget build(BuildContext context) {
    final c = controller;
    final zh = c.zh;
    final g = c.snapshot?.gateway;
    final denied = g?.error == 'access_denied';
    final busy =
        (g == null && c.ffiError == null) ||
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
            c.ffiError ??
                (busy
                    ? (zh ? '正在连接网关…' : 'Connecting…')
                    : denied
                    ? (zh ? '请检查配对或登录状态' : 'Check pairing or sign-in')
                    : (zh ? '网关离线' : 'Gateway offline')),
            style: context.title,
          ),
          if (!busy)
            PanelButton(
              selected: true,
              onTap: g?.canStart == true
                  ? c.startLocalGateway
                  : () => c.refresh(),
              child: Text(
                g?.canStart == true
                    ? (zh ? '启动本机网关' : 'Start local gateway')
                    : (zh ? '重试' : 'Retry'),
              ),
            ),
          if (c.ffiError != null && c.prefs.targetOverride != null)
            PanelButton(
              onTap: () => c.switchGatewayTarget('local'),
              child: Text(zh ? '切换到本机' : 'Use local gateway'),
            ),
        ],
      ),
    );
  }
}
