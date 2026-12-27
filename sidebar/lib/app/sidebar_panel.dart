import 'package:material_ui/material_ui.dart';

import '../config/sidebar_config.dart';
import '../features/accounts/account_view.dart';
import '../features/accounts/overview_view.dart';
import '../features/gateway/connection_view.dart';
import '../features/gateway/format.dart';
import '../features/gateway/gateway_view.dart';
import '../features/usage/usage_view.dart';
import '../features/translation/translation_view.dart';
import '../theme/brand_icons.dart';
import '../theme/desktop_theme.dart';
import '../ui/panel_button.dart';
import '../ui/panel_frame.dart';

import 'settings_view.dart';
import 'sidebar_controller.dart';

/// Compose feature pages here. Local destinations remain accessible even
/// when the gateway is unreachable or the native bridge could not load.
class ExpandedPanel extends StatelessWidget {
  const ExpandedPanel({super.key, required this.controller, this.onHeight});
  final SidebarController controller;
  final ValueChanged<double>? onHeight;

  @override
  Widget build(BuildContext context) {
    final c = controller;
    final zh = c.zh;
    final g = c.gateway;
    final snap = g.snapshot;
    final selected = g.selectedInstance;
    final page = c.page;
    final home = page == PanelPage.accounts;
    final top = c.resolvedPlacement == DockPlacement.top;
    void usage() => c.showPage(PanelPage.usage);
    final (title, content) = switch (page) {
      PanelPage.translation => (
        zh ? '翻译' : 'Translate',
        TranslationView(controller: c.translation, zh: zh),
      ),
      PanelPage.settings => (
        zh ? '设置' : 'Settings',
        SettingsSheet(controller: c),
      ),
      PanelPage.gateway => (
        zh ? '网关与控制台' : 'Gateway & dashboard',
        GatewayView(
          zh: zh,
          hasOverride: c.prefs.targetOverride != null,
          snapshot: snap,
          onBack: c.back,
          onSwitch: c.switchGatewayTarget,
          onOpen: (route) {
            c.back();
            g.openWebRoute(route);
          },
        ),
      ),
      PanelPage.accounts ||
      PanelPage.usage when snap == null || !snap.gateway.connected => (
        'Liftgate',
        ConnectionView(
          gateway: g,
          onUseLocal: c.prefs.targetOverride == null
              ? null
              : () => c.switchGatewayTarget('local'),
        ),
      ),
      PanelPage.usage => (
        selected?.displayName ?? (zh ? '用量' : 'Usage'),
        UsageSection(
          usage: selected ?? snap!.overview,
          zh: zh,
          mode: c.activityMode,
          onChanged: c.setActivityMode,
        ),
      ),
      PanelPage.accounts when selected != null => (
        selected.displayName,
        ProviderDetailView(
          instance: selected,
          zh: zh,
          onUsage: usage,
          onOpen: () => g.openWebRoute('/providers/${selected.id}'),
          onSetDefault: g.settingProvider
              ? null
              : () => g.setActiveProvider(selected),
        ),
      ),
      PanelPage.accounts => (
        'Liftgate',
        OverviewView(
          zh: zh,
          snapshot: snap!,
          showOffline: c.prefs.showOfflineInstances,
          onUsage: usage,
          onManage: () => g.openWebRoute('/providers'),
          onSelect: g.selectInstance,
        ),
      ),
    };
    final accountPage = home || page == PanelPage.usage;
    return PanelFrame(
      mover: c.mover,
      title: title,
      zh: zh,
      top: top,
      onHeight: onHeight,
      onBack: home && selected == null ? null : c.back,
      onCollapse: c.toggleExpanded,
      leading: home || page == PanelPage.usage && selected != null
          ? BrandIcon(
              brandKey: selected?.brandKey ?? 'liftgate',
              size: selected == null ? 26 : 20,
            )
          : null,
      actions: [
        if (home) ...[
          Command(
            SymbolIcon.translate,
            zh ? '翻译' : 'Translate',
            c.openTranslation,
          ),
          Command(
            SymbolIcon.refresh,
            zh ? '刷新配额' : 'Refresh quota',
            () => g.refresh(forceQuota: true),
            busy: g.refreshingQuota,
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
      scrollKey: (
        page,
        accountPage ? selected?.id : null,
        accountPage ? snap?.gateway.baseUrl : null,
      ),
      footer: _Footer(controller: c),
      child: content,
    );
  }
}

class _Footer extends StatelessWidget {
  const _Footer({required this.controller});
  final SidebarController controller;
  @override
  Widget build(BuildContext context) {
    final c = controller;
    final zh = c.zh;
    final top = c.resolvedPlacement == DockPlacement.top;
    final snap = c.gateway.snapshot;
    final collapse = zh ? '收起侧边栏' : 'Collapse sidebar';
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 7, vertical: 5),
      child: Row(
        children: [
          Expanded(
            child: PanelButton(
              onTap: c.page == PanelPage.gateway
                  ? c.back
                  : () => c.showPage(PanelPage.gateway),
              tooltip: zh ? '切换网关或打开控制台' : 'Switch gateway or open dashboard',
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
    );
  }
}
