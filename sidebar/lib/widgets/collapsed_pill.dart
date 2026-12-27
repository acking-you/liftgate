import 'dart:math' as math;

import 'package:material_ui/material_ui.dart';

import '../models/sidebar_models.dart';
import '../state/sidebar_controller.dart';
import '../theme/obsidian_theme.dart';

/// Compact floating capsule shown when collapsed (macOS top-center bar or Windows/Linux
/// bottom-right collapsible bar), and optionally below the expanded macOS HUD card.
class CollapsedBarPill extends StatefulWidget {
  const CollapsedBarPill({
    super.key,
    required this.controller,
    required this.onTap,
    this.isAttachedFooter = false,
  });

  final SidebarController controller;
  final VoidCallback onTap;
  final bool isAttachedFooter;

  @override
  State<CollapsedBarPill> createState() => _CollapsedBarPillState();
}

class _CollapsedBarPillState extends State<CollapsedBarPill> {
  bool _hovered = false;

  @override
  Widget build(BuildContext context) {
    final c = widget.controller;
    final snap = c.snapshot;
    final zh = c.zh;
    final isTopBar = c.resolvedPlacement == DockPlacement.top;
    final connected = snap?.gateway.connected ?? false;
    final pill = snap?.overview.primaryQuota;

    Color ringColor;
    double ringFraction;
    String primaryText;
    String secondaryText;

    if (c.ffiError != null) {
      ringColor = ObsidianColors.quotaCritical;
      ringFraction = 1.0;
      primaryText = zh ? '加载失败' : 'Load failed';
      secondaryText = zh ? '点击查看' : 'Inspect';
    } else if (snap == null) {
      ringColor = ObsidianColors.textMuted;
      ringFraction = 0.35;
      primaryText = 'Liftgate';
      secondaryText = zh ? '连接中…' : 'Loading…';
    } else if (!connected) {
      ringColor = ObsidianColors.quotaWarn;
      ringFraction = 0.25;
      primaryText = 'Liftgate';
      secondaryText = snap.gateway.starting
          ? (zh ? '启动中' : 'Starting')
          : snap.gateway.error == 'access_denied'
          ? (zh ? '需授权' : 'Sign in')
          : (zh ? '离线' : 'Offline');
    } else if (pill != null) {
      ringColor = ObsidianColors.quotaColorForRemaining(pill.remainingPct);
      ringFraction = (pill.remainingPct / 100.0).clamp(0.05, 1.0);
      final title = shortMeterTitle(pill, zh: zh);
      primaryText = '$title ${pill.remainingPct.round()}%';
      secondaryText = formatResetCountdown(
        pill.resetsAtUnixMs,
        zh: zh,
        compact: true,
      );
      if (secondaryText.isEmpty) {
        secondaryText = pill.displayName;
      }
    } else {
      ringColor = ObsidianColors.quotaHealthyStart;
      ringFraction = 1.0;
      primaryText = zh
          ? '已登录 ${snap.overview.loggedInCount} 实例'
          : '${snap.overview.loggedInCount} Ready';
      secondaryText = formatUsd(snap.overview.cost30dUsd, compactLarge: true);
    }

    final chevronIcon = widget.isAttachedFooter
        ? Icons.keyboard_arrow_up_rounded
        : (isTopBar
              ? Icons.keyboard_arrow_down_rounded
              : Icons.keyboard_arrow_up_rounded);

    return MouseRegion(
      cursor: SystemMouseCursors.click,
      onEnter: (_) => setState(() => _hovered = true),
      onExit: (_) => setState(() => _hovered = false),
      child: GestureDetector(
        onTap: widget.onTap,
        child: AnimatedContainer(
          duration: const Duration(milliseconds: 150),
          height: 36,
          padding: const EdgeInsets.symmetric(horizontal: 13),
          decoration: BoxDecoration(
            color: _hovered
                ? ObsidianColors.pillHover
                : ObsidianColors.pillBackground,
            borderRadius: BorderRadius.circular(18),
            border: Border.all(
              color: _hovered
                  ? ObsidianColors.borderActive
                  : ObsidianColors.borderMedium,
              width: 0.9,
            ),
            boxShadow: <BoxShadow>[
              BoxShadow(
                color: Colors.black.withValues(alpha: 0.45),
                blurRadius: 16,
                offset: const Offset(0, 6),
              ),
            ],
          ),
          child: Row(
            mainAxisSize: MainAxisSize.min,
            children: <Widget>[
              SizedBox(
                width: 14,
                height: 14,
                child: CustomPaint(
                  painter: _QuotaRingPainter(
                    color: ringColor,
                    fraction: ringFraction,
                  ),
                ),
              ),
              const SizedBox(width: 8),
              Flexible(
                flex: 3,
                child: Text(
                  primaryText,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: const TextStyle(
                    color: ObsidianColors.textPrimary,
                    fontSize: 12.5,
                    fontWeight: FontWeight.w600,
                    fontFeatures: tabularDigits,
                  ),
                ),
              ),
              if (secondaryText.isNotEmpty) ...<Widget>[
                const SizedBox(width: 8),
                Flexible(
                  flex: 2,
                  child: Text(
                    secondaryText,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: const TextStyle(
                      color: ObsidianColors.textSecondary,
                      fontSize: 11.8,
                      fontWeight: FontWeight.w500,
                      fontFeatures: tabularDigits,
                    ),
                  ),
                ),
              ],
              if (!widget.isAttachedFooter) ...<Widget>[
                const SizedBox(width: 6),
                Icon(
                  chevronIcon,
                  size: 16,
                  color: _hovered
                      ? ObsidianColors.textPrimary
                      : ObsidianColors.textMuted,
                ),
              ],
            ],
          ),
        ),
      ),
    );
  }
}

class _QuotaRingPainter extends CustomPainter {
  const _QuotaRingPainter({required this.color, required this.fraction});

  final Color color;
  final double fraction;

  @override
  void paint(Canvas canvas, Size size) {
    final center = Offset(size.width / 2, size.height / 2);
    final radius = (math.min(size.width, size.height) - 2.4) / 2;

    canvas.drawCircle(
      center,
      radius,
      Paint()
        ..style = PaintingStyle.stroke
        ..strokeWidth = 2.1
        ..color = ObsidianColors.quotaTrack,
    );

    canvas.drawArc(
      Rect.fromCircle(center: center, radius: radius),
      -math.pi / 2,
      2 * math.pi * fraction.clamp(0.05, 1.0),
      false,
      Paint()
        ..style = PaintingStyle.stroke
        ..strokeWidth = 2.1
        ..strokeCap = StrokeCap.round
        ..color = color,
    );
  }

  @override
  bool shouldRepaint(covariant _QuotaRingPainter oldDelegate) {
    return oldDelegate.color != color || oldDelegate.fraction != fraction;
  }
}
