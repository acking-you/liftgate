import 'package:cupertino_ui/cupertino_ui.dart' show CupertinoSwitch;
import 'package:material_ui/material_ui.dart';

import '../models/sidebar_models.dart';
import '../state/sidebar_controller.dart';
import '../theme/desktop_theme.dart';
import 'panel_button.dart';

class SettingsSheet extends StatelessWidget {
  const SettingsSheet({super.key, required this.controller});
  final SidebarController controller;
  @override
  Widget build(BuildContext context) {
    final c = controller;
    final p = c.prefs;
    final zh = c.zh;
    final auto = zh ? '跟随系统' : 'System';
    Widget toggle(String label, bool value, ValueChanged<bool> change) {
      final control = context.mac
          ? CupertinoSwitch(
              value: value,
              onChanged: change,
              activeTrackColor: context.colors.primary,
            )
          : Switch(
              value: value,
              onChanged: change,
              materialTapTargetSize: MaterialTapTargetSize.shrinkWrap,
              activeTrackColor: context.colors.primary,
              activeThumbColor: context.colors.onPrimary,
              inactiveTrackColor: Colors.transparent,
              inactiveThumbColor: context.colors.onSurfaceVariant,
            );
      return MergeSemantics(
        child: PanelButton(
          onTap: () => change(!value),
          child: Row(
            spacing: 8,
            children: [
              Expanded(child: Text(label)),
              SizedBox(
                width: context.mac ? 34 : 42,
                height: 23,
                child: FittedBox(child: control),
              ),
            ],
          ),
        ),
      );
    }

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        _Choice(zh ? '悬浮条位置' : 'Dock position', p.dockPlacement, {
          DockPlacement.auto: zh ? '自动' : 'Automatic',
          DockPlacement.top: zh ? '顶部' : 'Top',
          DockPlacement.bottomRight: zh ? '右下角' : 'Bottom right',
        }, c.setDockPlacement),
        _Choice(zh ? '语言' : 'Language', p.locale, {
          SidebarLocale.auto: auto,
          SidebarLocale.zh: '中文',
          SidebarLocale.en: 'English',
        }, c.setLocale),
        _Choice(zh ? '读取缓存间隔' : 'Read cache every', p.refreshSeconds, {
          for (final seconds in {15, 30, 60, 120, p.refreshSeconds})
            seconds: zh ? '$seconds 秒' : '$seconds sec',
        }, c.setRefreshSeconds),
        const SizedBox(height: 8),
        const Divider(),
        const SizedBox(height: 8),
        toggle(
          zh ? '收起后显示悬浮条' : 'Show compact bar when collapsed',
          p.showCompactBar,
          c.setShowCompactBar,
        ),
        toggle(
          zh ? '未固定时点外部收起' : 'Collapse on blur when unpinned',
          p.autoCollapseOnBlur,
          c.setAutoCollapseOnBlur,
        ),
        toggle(
          zh ? '显示未登录和已停用的账号' : 'Show signed-out and disabled accounts',
          p.showOfflineInstances,
          c.setShowOfflineInstances,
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

class _Choice<T> extends StatelessWidget {
  const _Choice(this.label, this.value, this.items, this.change);
  final String label;
  final T value;
  final Map<T, String> items;
  final ValueChanged<T> change;
  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.symmetric(horizontal: 9, vertical: 6),
    child: Row(
      spacing: 10,
      children: [
        Expanded(child: Text(label)),
        SizedBox(
          width: 132,
          child: PopupMenuButton<T>(
            tooltip: label,
            initialValue: value,
            onSelected: change,
            color: context.colors.surfaceContainer,
            elevation: 5,
            shape: RoundedRectangleBorder(
              borderRadius: BorderRadius.circular(8),
            ),
            itemBuilder: (context) => [
              for (final option in items.entries)
                PopupMenuItem(
                  value: option.key,
                  height: 32,
                  child: Text(option.value, style: context.body),
                ),
            ],
            child: DecoratedBox(
              decoration: BoxDecoration(
                color: context.colors.surfaceContainer,
                border: Border.all(color: context.colors.outlineVariant),
                borderRadius: BorderRadius.circular(context.mac ? 6 : 4),
              ),
              child: Padding(
                padding: const EdgeInsets.symmetric(horizontal: 9, vertical: 5),
                child: Row(
                  mainAxisAlignment: MainAxisAlignment.spaceBetween,
                  spacing: 10,
                  children: [
                    Flexible(
                      child: Text(
                        items[value]!,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                      ),
                    ),
                    SymbolIcon.down.icon(context, size: 12),
                  ],
                ),
              ),
            ),
          ),
        ),
      ],
    ),
  );
}
