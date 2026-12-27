import 'dart:io';

import 'package:material_ui/material_ui.dart';

import '../models/sidebar_models.dart';
import '../state/sidebar_controller.dart';
import '../theme/obsidian_theme.dart';

class SettingsSheet extends StatelessWidget {
  const SettingsSheet({super.key, required this.controller});

  final SidebarController controller;

  @override
  Widget build(BuildContext context) {
    final zh = controller.zh;
    final prefs = controller.prefs;
    final shortcutHint = Platform.isMacOS ? '⇧⌘L' : 'Ctrl+Shift+L';

    return Container(
      width: 344,
      padding: const EdgeInsets.all(15),
      decoration: BoxDecoration(
        color: const Color(0xFA14161D),
        borderRadius: BorderRadius.circular(16),
        border: Border.all(color: ObsidianColors.borderMedium, width: 0.9),
        boxShadow: <BoxShadow>[
          BoxShadow(
            color: Colors.black.withValues(alpha: 0.65),
            blurRadius: 26,
            offset: const Offset(0, 12),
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
                Icons.tune_rounded,
                size: 15,
                color: ObsidianColors.textPrimary,
              ),
              const SizedBox(width: 7),
              Expanded(
                child: Text(
                  zh ? '侧边栏设置' : 'Sidebar Preferences',
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: const TextStyle(
                    color: ObsidianColors.textPrimary,
                    fontSize: 13,
                    fontWeight: FontWeight.w600,
                  ),
                ),
              ),
              const SizedBox(width: 8),
              Text(
                shortcutHint,
                style: const TextStyle(
                  color: ObsidianColors.textMuted,
                  fontSize: 10.5,
                  fontFeatures: tabularDigits,
                ),
              ),
              const SizedBox(width: 8),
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
          const SizedBox(height: 12),
          Text(
            zh ? '悬浮条位置' : 'Bar Dock Position',
            style: const TextStyle(
              color: ObsidianColors.textSecondary,
              fontSize: 11,
            ),
          ),
          const SizedBox(height: 6),
          Row(
            children: <Widget>[
              _segment(
                label: zh ? '自动' : 'Auto',
                selected: prefs.dockPlacement == DockPlacement.auto,
                onTap: () => controller.setDockPlacement(DockPlacement.auto),
              ),
              const SizedBox(width: 6),
              _segment(
                label: zh ? '顶部 Bar' : 'Top Bar',
                selected: prefs.dockPlacement == DockPlacement.top,
                onTap: () => controller.setDockPlacement(DockPlacement.top),
              ),
              const SizedBox(width: 6),
              _segment(
                label: zh ? '右下角 Bar' : 'Bottom-Right',
                selected: prefs.dockPlacement == DockPlacement.bottomRight,
                onTap: () =>
                    controller.setDockPlacement(DockPlacement.bottomRight),
              ),
            ],
          ),
          const SizedBox(height: 12),
          _toggleRow(
            label: zh ? '失焦自动收起（未固定时）' : 'Auto-collapse on blur',
            value: prefs.autoCollapseOnBlur,
            onChanged: controller.setAutoCollapseOnBlur,
          ),
          const SizedBox(height: 8),
          _toggleRow(
            label: zh ? '显示未登录/停用实例' : 'Show unconfigured instances',
            value: prefs.showOfflineInstances,
            onChanged: controller.setShowOfflineInstances,
          ),
          const SizedBox(height: 10),
          Row(
            children: <Widget>[
              Expanded(
                child: Text(
                  zh ? '刷新周期' : 'Refresh',
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: const TextStyle(
                    color: ObsidianColors.textSecondary,
                    fontSize: 11.5,
                  ),
                ),
              ),
              const SizedBox(width: 8),
              for (final secs in const <int>[15, 30, 60, 120]) ...<Widget>[
                _tinyChip(
                  label: '${secs}s',
                  selected: prefs.refreshSeconds == secs,
                  onTap: () => controller.setRefreshSeconds(secs),
                ),
                const SizedBox(width: 4),
              ],
            ],
          ),
          const SizedBox(height: 10),
          Row(
            children: <Widget>[
              Expanded(
                child: Text(
                  zh ? '界面语言' : 'Language',
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: const TextStyle(
                    color: ObsidianColors.textSecondary,
                    fontSize: 11.5,
                  ),
                ),
              ),
              const SizedBox(width: 8),
              _tinyChip(
                label: zh ? '自动' : 'Auto',
                selected: prefs.locale == SidebarLocale.auto,
                onTap: () => controller.setLocale(SidebarLocale.auto),
              ),
              const SizedBox(width: 4),
              _tinyChip(
                label: '中文',
                selected: prefs.locale == SidebarLocale.zh,
                onTap: () => controller.setLocale(SidebarLocale.zh),
              ),
              const SizedBox(width: 4),
              _tinyChip(
                label: 'EN',
                selected: prefs.locale == SidebarLocale.en,
                onTap: () => controller.setLocale(SidebarLocale.en),
              ),
            ],
          ),
          const SizedBox(height: 12),
          Container(height: 1, color: ObsidianColors.borderSubtle),
          const SizedBox(height: 10),
          Row(
            children: <Widget>[
              Expanded(
                child: _footerButton(
                  icon: Icons.bolt_rounded,
                  label: zh ? '强制探测配额' : 'Probe Quota',
                  onTap: () {
                    controller.closeOverlays();
                    controller.refresh(forceQuota: true);
                  },
                ),
              ),
              const SizedBox(width: 8),
              Expanded(
                child: _footerButton(
                  icon: Icons.power_settings_new_rounded,
                  label: zh ? '退出侧边栏' : 'Quit',
                  danger: true,
                  onTap: controller.quitApp,
                ),
              ),
            ],
          ),
        ],
      ),
    );
  }

  Widget _segment({
    required String label,
    required bool selected,
    required VoidCallback onTap,
  }) {
    return Expanded(
      child: GestureDetector(
        onTap: onTap,
        child: MouseRegion(
          cursor: SystemMouseCursors.click,
          child: AnimatedContainer(
            duration: const Duration(milliseconds: 120),
            padding: const EdgeInsets.symmetric(vertical: 6.5),
            alignment: Alignment.center,
            decoration: BoxDecoration(
              color: selected
                  ? ObsidianColors.chipActive
                  : ObsidianColors.cardSurface,
              borderRadius: BorderRadius.circular(10),
              border: Border.all(
                color: selected
                    ? ObsidianColors.borderActive
                    : ObsidianColors.borderSubtle,
                width: 0.8,
              ),
            ),
            child: Text(
              label,
              style: TextStyle(
                color: selected
                    ? ObsidianColors.textPrimary
                    : ObsidianColors.textSecondary,
                fontSize: 11,
                fontWeight: selected ? FontWeight.w600 : FontWeight.w500,
              ),
            ),
          ),
        ),
      ),
    );
  }

  Widget _toggleRow({
    required String label,
    required bool value,
    required ValueChanged<bool> onChanged,
  }) {
    return Row(
      children: <Widget>[
        Expanded(
          child: Text(
            label,
            style: const TextStyle(
              color: ObsidianColors.textPrimary,
              fontSize: 12,
            ),
          ),
        ),
        SizedBox(
          height: 26,
          child: Transform.scale(
            scale: 0.72,
            alignment: Alignment.centerRight,
            child: Switch(
              value: value,
              onChanged: onChanged,
              activeThumbColor: ObsidianColors.quotaHealthyStart,
              materialTapTargetSize: MaterialTapTargetSize.shrinkWrap,
            ),
          ),
        ),
      ],
    );
  }

  Widget _tinyChip({
    required String label,
    required bool selected,
    required VoidCallback onTap,
  }) {
    return GestureDetector(
      onTap: onTap,
      child: MouseRegion(
        cursor: SystemMouseCursors.click,
        child: Container(
          padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 3.5),
          decoration: BoxDecoration(
            color: selected
                ? ObsidianColors.chipActive
                : ObsidianColors.cardSurface,
            borderRadius: BorderRadius.circular(8),
            border: Border.all(
              color: selected
                  ? ObsidianColors.borderActive
                  : ObsidianColors.borderSubtle,
              width: 0.7,
            ),
          ),
          child: Text(
            label,
            style: TextStyle(
              color: selected
                  ? ObsidianColors.textPrimary
                  : ObsidianColors.textMuted,
              fontSize: 10.5,
              fontWeight: FontWeight.w600,
              fontFeatures: tabularDigits,
            ),
          ),
        ),
      ),
    );
  }

  Widget _footerButton({
    required IconData icon,
    required String label,
    required VoidCallback onTap,
    bool danger = false,
  }) {
    final fg = danger
        ? ObsidianColors.quotaCritical
        : ObsidianColors.textPrimary;
    return GestureDetector(
      onTap: onTap,
      child: MouseRegion(
        cursor: SystemMouseCursors.click,
        child: Container(
          padding: const EdgeInsets.symmetric(vertical: 7.5),
          decoration: BoxDecoration(
            color: danger
                ? ObsidianColors.quotaCritical.withValues(alpha: 0.12)
                : ObsidianColors.cardSurface,
            borderRadius: BorderRadius.circular(10),
            border: Border.all(
              color: danger
                  ? ObsidianColors.quotaCritical.withValues(alpha: 0.35)
                  : ObsidianColors.borderSubtle,
              width: 0.8,
            ),
          ),
          child: Row(
            mainAxisAlignment: MainAxisAlignment.center,
            children: <Widget>[
              Icon(icon, size: 13.5, color: fg),
              const SizedBox(width: 6),
              Flexible(
                child: Text(
                  label,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    color: fg,
                    fontSize: 11.5,
                    fontWeight: FontWeight.w600,
                  ),
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}
