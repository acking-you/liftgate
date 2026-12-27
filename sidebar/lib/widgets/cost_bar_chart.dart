import 'dart:math' as math;

import 'package:material_ui/material_ui.dart';

import '../models/sidebar_models.dart';
import '../theme/obsidian_theme.dart';

class CostBarChart extends StatefulWidget {
  const CostBarChart({
    super.key,
    required this.points,
    required this.zh,
    this.height = 54,
  });

  final List<SidebarDayPoint> points;
  final bool zh;
  final double height;

  @override
  State<CostBarChart> createState() => _CostBarChartState();
}

class _CostBarChartState extends State<CostBarChart> {
  int? _hoveredIndex;

  @override
  Widget build(BuildContext context) {
    final points = widget.points;
    if (points.isEmpty) {
      return SizedBox(height: widget.height);
    }

    final hovered =
        (_hoveredIndex != null &&
            _hoveredIndex! >= 0 &&
            _hoveredIndex! < points.length)
        ? points[_hoveredIndex!]
        : null;

    return Column(
      mainAxisSize: MainAxisSize.min,
      children: <Widget>[
        LayoutBuilder(
          builder: (context, constraints) {
            final width = constraints.maxWidth;
            return MouseRegion(
              onHover: (event) {
                if (width <= 0 || points.isEmpty) return;
                final idx = ((event.localPosition.dx / width) * points.length)
                    .floor()
                    .clamp(0, points.length - 1);
                if (idx != _hoveredIndex) {
                  setState(() => _hoveredIndex = idx);
                }
              },
              onExit: (_) {
                if (_hoveredIndex != null) {
                  setState(() => _hoveredIndex = null);
                }
              },
              child: SizedBox(
                width: width,
                height: widget.height,
                child: CustomPaint(
                  painter: _CostBarsPainter(
                    points: points,
                    hoveredIndex: _hoveredIndex,
                  ),
                ),
              ),
            );
          },
        ),
        SizedBox(
          height: 16,
          child: AnimatedSwitcher(
            duration: const Duration(milliseconds: 120),
            child: hovered == null
                ? const SizedBox.shrink()
                : Align(
                    key: ValueKey<String>(hovered.dateIso),
                    alignment: Alignment.center,
                    child: Text(
                      '${hovered.shortLabel} · ${formatUsd(hovered.costUsd)} · ${formatCompactTokens(hovered.tokens)}',
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: const TextStyle(
                        color: ObsidianColors.textSecondary,
                        fontSize: 10.5,
                        fontFeatures: tabularDigits,
                      ),
                    ),
                  ),
          ),
        ),
      ],
    );
  }
}

class _CostBarsPainter extends CustomPainter {
  const _CostBarsPainter({required this.points, required this.hoveredIndex});

  final List<SidebarDayPoint> points;
  final int? hoveredIndex;

  @override
  void paint(Canvas canvas, Size size) {
    if (points.isEmpty || size.width <= 0 || size.height <= 0) return;

    double maxMetric = 0;
    bool useTokensFallback = true;
    for (final p in points) {
      if (p.costUsd > 0) useTokensFallback = false;
      maxMetric = math.max(maxMetric, p.costUsd);
    }
    if (useTokensFallback) {
      for (final p in points) {
        maxMetric = math.max(maxMetric, p.tokens.toDouble());
      }
    }

    final count = points.length;
    const gap = 3.5;
    final barWidth = ((size.width - gap * (count - 1)) / count).clamp(
      3.0,
      10.0,
    );
    final totalUsedWidth = barWidth * count + gap * (count - 1);
    final startX = (size.width - totalUsedWidth) / 2;

    for (var i = 0; i < count; i++) {
      final p = points[i];
      final raw = useTokensFallback ? p.tokens.toDouble() : p.costUsd;
      final ratio = maxMetric > 0 ? (raw / maxMetric).clamp(0.0, 1.0) : 0.0;
      final barHeight = ratio <= 0
          ? 2.5
          : (4.0 + (size.height - 6.0) * math.pow(ratio, 0.78)).clamp(
              4.0,
              size.height,
            );

      final x = startX + i * (barWidth + gap);
      final y = size.height - barHeight;
      final isHovered = hoveredIndex == i;

      // Subtle edge attenuation on the far left just like the reference HUD.
      final leftFade = i < 3 ? (0.45 + 0.18 * i) : 1.0;
      final baseColor = ratio <= 0
          ? const Color(0xFF232630)
          : Color.lerp(
              const Color(0xFF565B6B),
              const Color(0xFFF3F5FA),
              math.pow(ratio, 0.7).toDouble(),
            )!;
      final color = isHovered
          ? ObsidianColors.quotaHealthyStart
          : baseColor.withValues(
              alpha: (baseColor.a * leftFade).clamp(0.25, 1.0),
            );

      final rrect = RRect.fromRectAndCorners(
        Rect.fromLTWH(x, y, barWidth, barHeight),
        topLeft: Radius.circular(barWidth * 0.42),
        topRight: Radius.circular(barWidth * 0.42),
        bottomLeft: const Radius.circular(1.5),
        bottomRight: const Radius.circular(1.5),
      );

      if (isHovered) {
        canvas.drawRRect(
          rrect,
          Paint()
            ..color = ObsidianColors.quotaHealthyStart.withValues(alpha: 0.28)
            ..maskFilter = const MaskFilter.blur(BlurStyle.normal, 5),
        );
      }
      canvas.drawRRect(rrect, Paint()..color = color);
    }
  }

  @override
  bool shouldRepaint(covariant _CostBarsPainter oldDelegate) {
    return oldDelegate.points != points ||
        oldDelegate.hoveredIndex != hoveredIndex;
  }
}
