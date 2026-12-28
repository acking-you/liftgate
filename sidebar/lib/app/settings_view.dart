import 'package:material_ui/material_ui.dart';

import '../config/sidebar_config.dart';
import '../features/desktop/widgets.dart' show Note;
import '../theme/desktop_theme.dart';
import '../ui/panel_button.dart';
import '../ui/panel_row.dart';
import '../ui/setting_rows.dart';

import 'shortcut_setting.dart';
import 'sidebar_controller.dart';

class SettingsSheet extends StatelessWidget {
  const SettingsSheet({super.key, required this.controller});
  final SidebarController controller;
  @override
  Widget build(BuildContext context) {
    final c = controller;
    final p = c.prefs;
    final zh = c.zh;
    final auto = zh ? '跟随系统' : 'System';

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (c.native && c.desktop.connectable) ...[
          if (c.desktop.owner) ...[
            ShortcutSetting(c),
            SettingToggle(
              zh ? '拖动文件时显示接收区' : 'Show target while dragging files',
              c.dragHints,
              c.toggleDragHints,
            ),
            if (c.dragUnavailable)
              Note(
                zh ? '系统拖放提示不可用，可重新开启或把文件拖到已显示的悬浮条。' : 'Drag preview unavailable. Retry or drop onto the visible bar.',
                warning: true,
              ),
          ],
          PanelButton(
            onTap: c.openDevices,
            child: Row(
              children: [
                Expanded(
                  child: Text(
                    zh ? '设备配对与剪贴板同步' : 'Pair devices & share clipboard',
                    style: context.body,
                  ),
                ),
                SymbolIcon.next.icon(context, size: 11),
              ],
            ),
          ),
          const Divider(),
        ],
        SettingChoice(zh ? '悬浮条位置' : 'Dock position', p.dockPlacement, {
          DockPlacement.auto: zh ? '自动' : 'Automatic',
          DockPlacement.top: zh ? '顶部' : 'Top',
          DockPlacement.bottomRight: zh ? '右下角' : 'Bottom right',
        }, c.setDockPlacement),
        if (c.mover case final mover?)
          Align(
            alignment: Alignment.centerLeft,
            child: PanelButton(
              onTap: mover.resetPosition,
              child: Text(
                zh ? '恢复停靠位置' : 'Restore dock position',
                style: context.caption.copyWith(color: context.colors.primary),
              ),
            ),
          ),
        SettingChoice(zh ? '语言' : 'Language', p.locale, {
          SidebarLocale.auto: auto,
          SidebarLocale.zh: '中文',
          SidebarLocale.en: 'English',
        }, c.setLocale),
        SettingChoice(zh ? '读取缓存间隔' : 'Read cache every', p.refreshSeconds, {
          for (final seconds in {15, 30, 60, 120, p.refreshSeconds})
            seconds: zh ? '$seconds 秒' : '$seconds sec',
        }, c.setRefreshSeconds),
        const SizedBox(height: 8),
        const Divider(),
        const SizedBox(height: 8),
        SettingToggle(
          zh ? '收起后显示悬浮条' : 'Show compact bar when collapsed',
          p.showCompactBar,
          c.setShowCompactBar,
        ),
        SettingToggle(
          zh ? '未固定时点外部收起' : 'Collapse on blur when unpinned',
          p.autoCollapseOnBlur,
          c.setAutoCollapseOnBlur,
        ),
        SettingToggle(
          zh ? '显示未登录和已停用的账号' : 'Show signed-out and disabled accounts',
          p.showOfflineInstances,
          c.setShowOfflineInstances,
        ),
        PanelButton(
          onTap: c.openSystem,
          child: Row(
            children: [
              Expanded(
                child: Text(
                  context.mac
                      ? (zh ? '键鼠、唤醒与系统设置' : 'Input, wake & system settings')
                      : (zh ? '唤醒与系统设置' : 'Wake & system settings'),
                  style: context.body,
                ),
              ),
              SymbolIcon.next.icon(context, size: 11),
            ],
          ),
        ),
        if (c.shortcutHint case final hint?)
          ValueRow(zh ? '展开或收起' : 'Toggle sidebar', hint),
        const SizedBox(height: 10),
        const Divider(),
        const SizedBox(height: 8),
        Align(
          alignment: Alignment.centerLeft,
          child: PanelButton(
            onTap: c.quitApp,
            child: Text(
              zh ? '退出侧边栏' : 'Quit Sidebar',
              style: context.body.copyWith(color: context.colors.error),
            ),
          ),
        ),
      ],
    );
  }
}
