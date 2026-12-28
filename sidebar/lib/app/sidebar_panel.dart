import 'package:material_ui/material_ui.dart';

import '../config/sidebar_config.dart';
import '../features/accounts/account_view.dart';
import '../features/accounts/overview_view.dart';
import '../features/gateway/connection_view.dart';
import '../features/gateway/format.dart';
import '../features/gateway/gateway_view.dart';
import '../features/usage/usage_view.dart';
import '../features/translation/translation_view.dart';
import '../features/desktop/devices_view.dart';
import '../features/desktop/files_view.dart';
import '../features/desktop/input_view.dart';
import '../features/desktop/system_view.dart';
import '../features/desktop/widgets.dart';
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
      PanelPage.files => (zh ? '文件' : 'Files', FilesView(c)),
      PanelPage.devices => (
        zh ? '设备与剪贴板' : 'Devices & clipboard',
        DevicesView(c.desktop),
      ),
      PanelPage.input => (
        zh ? '鼠标与键盘' : 'Mouse & keyboard',
        InputView(c.desktop),
      ),
      PanelPage.system => (zh ? '系统与权限' : 'System', SystemView(c)),
      PanelPage.translation => (
        zh ? '翻译' : 'Translate',
        Column(
          children: [
            if (c.needsAccessibility && c.selectionEnabled)
              DeskButton(
                zh
                    ? '允许辅助功能以开启划词翻译'
                    : 'Allow Accessibility to translate selections',
                c.openAccessibility,
                primary: true,
              ),
            if (c.hasIncoming)
              Row(
                children: [
                  Expanded(
                    child: Note(
                      zh ? '用新文字替换草稿？' : 'Replace draft with incoming text?',
                    ),
                  ),
                  DeskButton(zh ? '保留' : 'Keep', () => c.resolveImport(false)),
                  DeskButton(
                    zh ? '替换' : 'Replace',
                    () => c.resolveImport(true),
                    primary: true,
                  ),
                ],
              ),
            TranslationView(
              controller: c.translation,
              zh: zh,
              onOcr: context.mac ? c.captureText : null,
              onChat: () => g.openWebRoute('/chat'),
            ),
          ],
        ),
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
        if (page.supportsWide)
          Command(
            SymbolIcon.expand,
            zh ? '切换宽度' : 'Toggle width',
            c.desktop.toggleWide,
            active: c.desktop.wide,
          ),
        if (home) ...[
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
      child: home && selected == null
          ? Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [_Tools(c), content],
            )
          : content,
    );
  }
}

class _Tools extends StatelessWidget {
  const _Tools(this.c);
  final SidebarController c;

  @override
  Widget build(BuildContext context) {
    final zh = c.zh, d = c.desktop;
    Widget tool(
      SymbolIcon icon,
      String label,
      VoidCallback open, {
      bool active = false,
      String? hint,
    }) {
      final color = active ? context.colors.primary : context.colors.onSurface;
      return Expanded(
        child: PanelButton(
          tooltip: hint ?? label,
          onTap: open,
          padding: const EdgeInsets.symmetric(vertical: 9, horizontal: 3),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            spacing: 4,
            children: [
              icon.icon(
                context,
                size: 19,
                color: active ? color : context.colors.onSurfaceVariant,
              ),
              Text(
                label,
                style: context.caption.copyWith(color: color),
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
              ),
            ],
          ),
        ),
      );
    }

    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 4),
      child: Row(
        children: [
          tool(
            SymbolIcon.translate,
            zh ? '翻译' : 'Translate',
            c.openTranslation,
            hint: c.shortcut.active
                ? '${zh ? "翻译" : "Translate"} · ${c.shortcut.label}'
                : null,
          ),
          tool(
            SymbolIcon.folder,
            zh ? '发送文件' : 'Files',
            c.openFiles,
            active: d.draft.isNotEmpty || d.active != null,
          ),
          if (d.connectable) ...[
            tool(
              SymbolIcon.clipboard,
              zh ? '剪贴板同步' : 'Clipboard',
              c.openDevices,
              active: d.sharing,
            ),
            if (d.supportsInput)
              tool(
                SymbolIcon.keyboard,
                zh ? '键鼠' : 'Input',
                c.openInput,
                active: d.inputEnabled && !d.paused,
                hint: zh ? '鼠标速度与键盘映射' : 'Pointer speed & keyboard mappings',
              ),
            tool(
              SymbolIcon.system,
              zh ? '系统工具' : 'System',
              c.openSystem,
              active: d.awake,
            ),
          ],
        ],
      ),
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
