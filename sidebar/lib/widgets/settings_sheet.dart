import 'package:material_ui/material_ui.dart';

import '../models/sidebar_models.dart';
import '../state/sidebar_controller.dart';
import '../theme/obsidian_theme.dart';
import 'panel_button.dart';

class SettingsSheet extends StatelessWidget {
  const SettingsSheet({super.key, required this.controller});

  final SidebarController controller;

  @override
  Widget build(BuildContext context) {
    final zh = controller.zh;
    final prefs = controller.prefs;
    final auto = zh ? '自动' : 'Auto';
    return PanelPopover(
      icon: Icons.tune_rounded,
      title: zh ? '侧边栏设置' : 'Sidebar Preferences',
      hint: controller.shortcutHint,
      close: controller.closeOverlays,
      children: [
        _choices(zh ? '悬浮条位置' : 'Dock position', prefs.dockPlacement, {
          DockPlacement.auto: auto,
          DockPlacement.top: zh ? '顶部' : 'Top',
          DockPlacement.bottomRight: zh ? '右下角' : 'Bottom right',
        }, controller.setDockPlacement),
        _toggle(
          zh ? '失焦时收起（未固定时）' : 'Collapse on blur when unpinned',
          prefs.autoCollapseOnBlur,
          controller.setAutoCollapseOnBlur,
        ),
        _toggle(
          zh ? '显示未登录或已停用的实例' : 'Show unverified and disabled accounts',
          prefs.showOfflineInstances,
          controller.setShowOfflineInstances,
        ),
        _choices(zh ? '缓存刷新周期' : 'Refresh cache', prefs.refreshSeconds, {
          for (final seconds in [15, 30, 60, 120]) seconds: '${seconds}s',
        }, controller.setRefreshSeconds),
        _choices(zh ? '界面语言' : 'Language', prefs.locale, {
          SidebarLocale.auto: auto,
          SidebarLocale.zh: '中文',
          SidebarLocale.en: 'EN',
        }, controller.setLocale),
        const Divider(color: ObsidianColors.borderSubtle, height: 20),
        Wrap(
          alignment: WrapAlignment.spaceBetween,
          spacing: 8,
          runSpacing: 8,
          children: [
            PanelButton(
              onTap: controller.refreshingQuota
                  ? null
                  : () {
                      controller.closeOverlays();
                      controller.refresh(forceQuota: true);
                    },
              child: Text(zh ? '立即刷新配额' : 'Refresh quota now'),
            ),
            PanelButton(
              onTap: controller.quitApp,
              child: Text(
                zh ? '退出侧边栏' : 'Quit Sidebar',
                style: const TextStyle(color: ObsidianColors.quotaCritical),
              ),
            ),
          ],
        ),
      ],
    );
  }

  static const _label = TextStyle(
    color: ObsidianColors.textSecondary,
    fontSize: 11.5,
  );
  Widget _choices<T>(
    String name,
    T current,
    Map<T, String> choices,
    ValueChanged<T> change,
  ) => Padding(
    padding: const EdgeInsets.symmetric(vertical: 6),
    child: Wrap(
      alignment: WrapAlignment.spaceBetween,
      crossAxisAlignment: WrapCrossAlignment.center,
      spacing: 6,
      runSpacing: 6,
      children: [
        Text(name, style: _label),
        Wrap(
          spacing: 4,
          runSpacing: 4,
          children: [
            for (final choice in choices.entries)
              PanelButton(
                selected: choice.key == current,
                onTap: () => change(choice.key),
                child: Text(choice.value),
              ),
          ],
        ),
      ],
    ),
  );

  Widget _toggle(String name, bool current, ValueChanged<bool> change) =>
      MergeSemantics(
        child: InkWell(
          onTap: () => change(!current),
          child: Row(
            children: [
              Expanded(child: Text(name, style: _label)),
              Switch(
                value: current,
                onChanged: change,
                materialTapTargetSize: MaterialTapTargetSize.shrinkWrap,
              ),
            ],
          ),
        ),
      );
}
