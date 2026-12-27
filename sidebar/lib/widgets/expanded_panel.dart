import 'package:material_ui/material_ui.dart';

import '../models/sidebar_models.dart';
import '../state/sidebar_controller.dart';
import '../theme/brand_icons.dart';
import '../theme/obsidian_theme.dart';
import 'collapsed_pill.dart';
import 'overview_view.dart';
import 'panel_button.dart';
import 'provider_detail_view.dart';
import 'settings_sheet.dart';
import 'web_links_popover.dart';

/// Main obsidian translucent glass floating HUD panel.
/// - On macOS (`DockPlacement.top`): anchors from top-center and includes the sleek floating
///   indicator pill right underneath (matching the reference screenshot).
/// - On Windows & Linux (`DockPlacement.bottomRight`): anchors to the bottom-right corner and
///   collapses downward cleanly back into the corner bar.
class ExpandedHudPanel extends StatelessWidget {
  const ExpandedHudPanel({super.key, required this.controller});

  final SidebarController controller;

  @override
  Widget build(BuildContext context) {
    final isTopBar = controller.resolvedPlacement == DockPlacement.top;
    final zh = controller.zh;

    return Column(
      mainAxisSize: MainAxisSize.max,
      children: <Widget>[
        Expanded(
          child: Stack(
            clipBehavior: Clip.none,
            children: <Widget>[
              Container(
                decoration: BoxDecoration(
                  borderRadius: BorderRadius.circular(24),
                  gradient: const LinearGradient(
                    begin: Alignment.topCenter,
                    end: Alignment.bottomCenter,
                    colors: <Color>[
                      ObsidianColors.panelTop,
                      ObsidianColors.panelBottom,
                    ],
                  ),
                  border: Border.all(
                    color: ObsidianColors.borderMedium,
                    width: 0.95,
                  ),
                  boxShadow: <BoxShadow>[
                    BoxShadow(
                      color: Colors.black.withValues(alpha: 0.62),
                      blurRadius: 34,
                      offset: const Offset(0, 14),
                    ),
                  ],
                ),
                child: ClipRRect(
                  borderRadius: BorderRadius.circular(23.5),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: <Widget>[
                      _buildTopBar(zh, isTopBar),
                      _buildProviderStrip(zh),
                      Expanded(child: _buildBody(zh)),
                      _buildFooter(zh),
                    ],
                  ),
                ),
              ),
              if (controller.showWebLinks || controller.showSettings)
                Positioned.fill(
                  child: GestureDetector(
                    behavior: HitTestBehavior.translucent,
                    onTap: controller.closeOverlays,
                    child: const SizedBox.expand(),
                  ),
                ),
              if (controller.showWebLinks || controller.showSettings)
                Positioned.fill(
                  left: 12,
                  top: 8,
                  right: 12,
                  bottom: 52,
                  child: Align(
                    alignment: Alignment.bottomRight,
                    child: SingleChildScrollView(
                      child: controller.showSettings
                          ? SettingsSheet(controller: controller)
                          : WebLinksPopover(controller: controller),
                    ),
                  ),
                ),
              if (controller.toastMessage != null)
                Positioned(
                  left: 20,
                  right: 20,
                  bottom: 52,
                  child: Center(
                    child: Container(
                      padding: const EdgeInsets.symmetric(
                        horizontal: 12,
                        vertical: 6,
                      ),
                      decoration: BoxDecoration(
                        color: const Color(0xF51D212B),
                        borderRadius: BorderRadius.circular(12),
                        border: Border.all(color: ObsidianColors.borderMedium),
                      ),
                      child: Text(
                        controller.toastMessage!,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: const TextStyle(
                          color: ObsidianColors.textPrimary,
                          fontSize: 11.5,
                        ),
                      ),
                    ),
                  ),
                ),
            ],
          ),
        ),
        if (isTopBar) ...<Widget>[
          const SizedBox(height: 8),
          CollapsedBarPill(
            controller: controller,
            isAttachedFooter: true,
            onTap: () => controller.setExpanded(false),
          ),
        ],
      ],
    );
  }

  Widget _buildTopBar(bool zh, bool isTopBar) {
    final inDetail = controller.selectedInstance != null;
    final pinned = controller.prefs.pinned;
    final collapseIcon = isTopBar
        ? Icons.keyboard_arrow_up_rounded
        : Icons.keyboard_arrow_down_rounded;

    return Padding(
      padding: const EdgeInsets.fromLTRB(16, 13, 16, 8),
      child: Row(
        children: <Widget>[
          if (inDetail) ...[
            PanelButton(
              onTap: controller.selectOverview,
              child: Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  const Icon(Icons.arrow_back_rounded, size: 13),
                  const SizedBox(width: 4),
                  Text(zh ? '返回总览' : 'Overview'),
                ],
              ),
            ),
            const Spacer(),
          ] else ...[
            const BrandIcon(brandKey: 'liftgate', size: 20),
            const SizedBox(width: 8),
            const Text(
              'Liftgate',
              style: TextStyle(
                color: ObsidianColors.textPrimary,
                fontSize: 13.5,
                fontWeight: FontWeight.w700,
              ),
            ),
            const SizedBox(width: 10),
            Expanded(
              child: Text(
                zh ? '用量统计' : 'Usage & Quota',
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: const TextStyle(
                  color: ObsidianColors.textSecondary,
                  fontSize: 12.5,
                  fontWeight: FontWeight.w500,
                ),
              ),
            ),
          ],
          _CircleIconButton(
            icon: Icons.open_in_new_rounded,
            tooltip: zh ? '打开 Web 控制台' : 'Open Web Dashboard',
            onTap: () => controller.openWebRoute(
              inDetail
                  ? '/providers/${controller.selectedInstance!.id}'
                  : '/usage',
            ),
          ),
          const SizedBox(width: 7),
          _CircleIconButton(
            icon: Icons.push_pin_rounded,
            active: pinned,
            tooltip: pinned
                ? (zh ? '已固定（点击取消固定）' : 'Pinned (click to unpin)')
                : (zh ? '固定在屏幕上' : 'Pin on screen'),
            onTap: controller.togglePinned,
          ),
          const SizedBox(width: 7),
          _CircleIconButton(
            icon: collapseIcon,
            tooltip: zh ? '收起到悬浮条' : 'Collapse to bar',
            onTap: () => controller.setExpanded(false),
          ),
        ],
      ),
    );
  }

  Widget _buildProviderStrip(bool zh) {
    final instances = controller.visibleInstances;
    final selectedId = controller.selectedInstanceId;
    return Padding(
      padding: const EdgeInsets.fromLTRB(16, 2, 16, 8),
      child: Row(
        children: [
          PanelButton(
            selected: selectedId == null,
            onTap: controller.selectOverview,
            child: Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                const Icon(Icons.segment_rounded, size: 13.5),
                const SizedBox(width: 5),
                Text(zh ? '总览' : 'Overview'),
              ],
            ),
          ),
          const SizedBox(width: 8),
          Expanded(
            child: SingleChildScrollView(
              scrollDirection: Axis.horizontal,
              child: Row(
                spacing: 6,
                children: [
                  for (final inst in instances)
                    PanelButton(
                      selected: selectedId == inst.id,
                      onTap: () => controller.selectInstance(inst.id),
                      tooltip: inst.displayName,
                      child: Row(
                        mainAxisSize: MainAxisSize.min,
                        spacing: 5,
                        children: [
                          BrandIcon(brandKey: inst.brandKey, size: 13),
                          ConstrainedBox(
                            constraints: const BoxConstraints(maxWidth: 160),
                            child: Text(
                              inst.displayName,
                              maxLines: 1,
                              overflow: TextOverflow.ellipsis,
                            ),
                          ),
                          if (inst.loggedIn)
                            Icon(
                              Icons.circle,
                              size: 5,
                              color: ObsidianColors.quotaColorForRemaining(
                                inst.primaryMeter?.remainingPct,
                                blocked: inst.quotaBlocked,
                              ),
                            ),
                        ],
                      ),
                    ),
                ],
              ),
            ),
          ),
        ],
      ),
    );
  }

  Widget _buildBody(bool zh) {
    if (controller.ffiError != null && controller.snapshot == null) {
      return Center(
        child: Padding(
          padding: const EdgeInsets.all(24),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: <Widget>[
              const Icon(
                Icons.error_outline_rounded,
                size: 28,
                color: ObsidianColors.quotaCritical,
              ),
              const SizedBox(height: 10),
              Text(
                zh ? '无法加载侧边栏数据' : 'Cannot load sidebar data',
                style: const TextStyle(
                  color: ObsidianColors.textPrimary,
                  fontSize: 14,
                  fontWeight: FontWeight.w600,
                ),
              ),
              const SizedBox(height: 6),
              Text(
                controller.ffiError!,
                textAlign: TextAlign.center,
                style: const TextStyle(
                  color: ObsidianColors.textSecondary,
                  fontSize: 11.5,
                ),
              ),
              if (controller.prefs.targetOverride != 'local')
                TextButton(
                  onPressed: () => controller.switchGatewayTarget('local'),
                  child: Text(zh ? '切换至本地网关' : 'Switch to local gateway'),
                ),
            ],
          ),
        ),
      );
    }

    final snap = controller.snapshot;
    if (snap == null) {
      return Center(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            const SizedBox(
              width: 22,
              height: 22,
              child: CircularProgressIndicator(
                strokeWidth: 2,
                color: ObsidianColors.quotaHealthyStart,
              ),
            ),
            const SizedBox(height: 10),
            Text(
              zh ? '正在连接 Liftgate 网关…' : 'Connecting to Liftgate…',
              style: const TextStyle(
                color: ObsidianColors.textSecondary,
                fontSize: 12,
              ),
            ),
          ],
        ),
      );
    }

    final selected = controller.selectedInstance;
    if (selected != null) {
      return ProviderDetailView(controller: controller, instance: selected);
    }
    return OverviewView(controller: controller, snapshot: snap);
  }

  Widget _buildFooter(bool zh) {
    final snap = controller.snapshot;
    final updatedAt = snap != null
        ? formatClockHm(snap.generatedAtUnixMs)
        : '--:--';
    final targetName = snap?.gateway.targetName ?? '…';
    final connected = snap?.gateway.connected ?? false;

    return Container(
      padding: const EdgeInsets.fromLTRB(16, 8, 16, 12),
      decoration: const BoxDecoration(
        border: Border(
          top: BorderSide(color: ObsidianColors.borderSubtle, width: 0.7),
        ),
      ),
      child: Row(
        children: <Widget>[
          Text(
            zh ? '更新于 $updatedAt' : 'Updated $updatedAt',
            style: const TextStyle(
              color: ObsidianColors.textMuted,
              fontSize: 11.5,
              fontFeatures: tabularDigits,
            ),
          ),
          const SizedBox(width: 10),
          Expanded(
            child: Align(
              alignment: Alignment.centerLeft,
              child: PanelButton(
                tooltip: targetName,
                selected: controller.showWebLinks,
                onTap: controller.toggleWebLinks,
                child: Row(
                  mainAxisSize: MainAxisSize.min,
                  spacing: 4,
                  children: [
                    Icon(
                      Icons.circle,
                      size: 6,
                      color: connected
                          ? ObsidianColors.quotaHealthyStart
                          : ObsidianColors.quotaWarn,
                    ),
                    Flexible(
                      child: Text(
                        targetName,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                      ),
                    ),
                    const Icon(Icons.unfold_more_rounded, size: 12),
                  ],
                ),
              ),
            ),
          ),
          const SizedBox(width: 8),
          _CircleIconButton(
            icon: Icons.language_rounded,
            active: controller.showWebLinks,
            tooltip: zh ? '快捷跳转 Web 页面 / 切换网关' : 'Web Links & Targets',
            onTap: controller.toggleWebLinks,
          ),
          const SizedBox(width: 7),
          _CircleIconButton(
            icon: Icons.refresh_rounded,
            spinning: controller.refreshingQuota,
            tooltip: zh ? '刷新用量与配额（点击实时探测）' : 'Refresh usage & probe quota',
            onTap: () => controller.refresh(forceQuota: true),
          ),
          const SizedBox(width: 7),
          _CircleIconButton(
            icon: Icons.settings_rounded,
            active: controller.showSettings,
            tooltip: zh ? '侧边栏设置' : 'Settings',
            onTap: controller.toggleSettings,
          ),
        ],
      ),
    );
  }
}

class _CircleIconButton extends StatelessWidget {
  const _CircleIconButton({
    required this.icon,
    required this.tooltip,
    required this.onTap,
    this.active = false,
    this.spinning = false,
  });
  final IconData icon;
  final String tooltip;
  final VoidCallback onTap;
  final bool active, spinning;

  @override
  Widget build(BuildContext context) => PanelButton(
    circle: true,
    tooltip: tooltip,
    selected: active,
    onTap: spinning ? null : onTap,
    child: spinning
        ? const SizedBox.square(
            dimension: 14,
            child: CircularProgressIndicator(strokeWidth: 1.8),
          )
        : Icon(icon, size: 15),
  );
}
