import 'dart:math' as math;

import 'package:material_ui/material_ui.dart';

import '../models/sidebar_models.dart';
import '../theme/obsidian_theme.dart';
import 'panel_button.dart';

class TokenActivity extends StatelessWidget {
  const TokenActivity({
    super.key,
    required this.mode,
    required this.onModeChanged,
    required this.usage,
    required this.zh,
  });

  final ActivityMode mode;
  final ValueChanged<ActivityMode> onModeChanged;
  final SidebarUsage usage;
  final bool zh;

  @override
  Widget build(BuildContext context) {
    if (!usage.hasSeries) {
      return Text(
        zh
            ? '暂时无法加载用量历史，请稍后刷新。'
            : 'Usage history is unavailable. Try refreshing later.',
        style: const TextStyle(
          color: ObsidianColors.textSecondary,
          fontSize: 12,
        ),
      );
    }
    final points = switch (mode) {
      ActivityMode.daily => usage.heatmap,
      ActivityMode.weekly => usage.weeklySeries,
      ActivityMode.cumulative => usage.cumulativeSeries,
    };
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Wrap(
          alignment: WrapAlignment.spaceBetween,
          crossAxisAlignment: WrapCrossAlignment.center,
          spacing: 8,
          runSpacing: 6,
          children: [
            Text(
              zh ? 'Token 活动' : 'Token Activity',
              style: const TextStyle(
                color: ObsidianColors.textPrimary,
                fontSize: 13.5,
                fontWeight: FontWeight.w600,
              ),
            ),
            Wrap(
              spacing: 4,
              runSpacing: 4,
              children: [
                for (final value in ActivityMode.values)
                  PanelButton(
                    onTap: () => onModeChanged(value),
                    selected: value == mode,
                    child: Text(switch (value) {
                      ActivityMode.daily => zh ? '每天' : 'Daily',
                      ActivityMode.weekly => zh ? '每周' : 'Weekly',
                      ActivityMode.cumulative => zh ? '累计' : 'Total',
                    }),
                  ),
              ],
            ),
          ],
        ),
        const SizedBox(height: 10),
        UsagePlot(key: ValueKey(mode), points: points, mode: mode, zh: zh),
      ],
    );
  }
}

/// Cost bars and all three activity views use the same hit testing and caption.
/// Each grid column represents seven dates. Other charts have one row.
class UsagePlot extends StatefulWidget {
  const UsagePlot({
    super.key,
    required this.points,
    required this.zh,
    this.mode,
  });
  final List<SidebarDayPoint> points;
  final bool zh;
  final ActivityMode? mode;

  @override
  State<UsagePlot> createState() => _UsagePlotState();
}

class _UsagePlotState extends State<UsagePlot> {
  int? _hover;

  void _highlight(int? index) {
    if (_hover != index) setState(() => _hover = index);
  }

  @override
  Widget build(BuildContext context) {
    final points = widget.points;
    final mode = widget.mode;
    if (points.isEmpty) return const SizedBox.shrink();
    final rows = mode == ActivityMode.daily ? 7 : 1;
    final cols = (points.length / rows).ceil();
    final index = _hover;
    final selected = index == null ? null : points.elementAtOrNull(index);
    final daily = mode == ActivityMode.daily;
    return LayoutBuilder(
      builder: (context, box) {
        // Keep the hit area, painted cells and month labels on the same grid.
        final width = daily
            ? math.min(box.maxWidth, cols * 13.0)
            : box.maxWidth;
        final height = daily
            ? width / cols * rows
            : mode == null
            ? 46.0
            : 86.0;
        if (width <= 0) return const SizedBox.shrink();
        void pointAt(Offset offset) {
          final x = offset.dx / width;
          final col = mode == ActivityMode.cumulative
              ? (x * (cols - 1)).round()
              : (x * cols).floor();
          final row = (offset.dy / height * rows).floor();
          final hit = col.clamp(0, cols - 1) * rows + row.clamp(0, rows - 1);
          _highlight(hit < points.length ? hit : null);
        }

        return Center(
          child: SizedBox(
            width: width,
            child: Column(
              children: [
                MouseRegion(
                  onHover: (event) => pointAt(event.localPosition),
                  onExit: (_) => _highlight(null),
                  child: GestureDetector(
                    behavior: HitTestBehavior.opaque,
                    onTapUp: (event) => pointAt(event.localPosition),
                    child: CustomPaint(
                      size: Size(width, height),
                      painter: switch (mode) {
                        ActivityMode.daily => _HeatmapPainter(
                          points,
                          cols,
                          index,
                        ),
                        ActivityMode.cumulative => _CumulativeAreaPainter(
                          series: points,
                          hoveredIndex: index,
                        ),
                        _ => _BarsPainter(points, index, cost: mode == null),
                      },
                    ),
                  ),
                ),
                const SizedBox(height: 4),
                SizedBox(
                  height: MediaQuery.textScalerOf(context).scale(14),
                  child: selected != null
                      ? FittedBox(
                          fit: BoxFit.scaleDown,
                          child: Text(
                            '${selected.shortLabel} · ${formatCompactTokens(selected.tokens)} · ${formatUsd(selected.costUsd)}',
                            style: _caption,
                          ),
                        )
                      : daily
                      ? _months(width, cols)
                      : null,
                ),
              ],
            ),
          ),
        );
      },
    );
  }

  static const _caption = TextStyle(
    color: ObsidianColors.textSecondary,
    fontSize: 10.5,
    fontFeatures: tabularDigits,
  );
  static const _names = [
    'Jan',
    'Feb',
    'Mar',
    'Apr',
    'May',
    'Jun',
    'Jul',
    'Aug',
    'Sep',
    'Oct',
    'Nov',
    'Dec',
  ];

  Widget _months(double width, int cols) {
    final labels = <Widget>[];
    final scale = MediaQuery.textScalerOf(context).scale(10.5);
    final labelWidth = scale * 2.3;
    var lastEnd = -1.0;
    for (var col = 0; col < cols; col++) {
      final month = widget.points[col * 7].month;
      if (col > 0 && widget.points[(col - 1) * 7].month == month) continue;
      if (col == 0 && cols > 1 && widget.points[7].month != month) continue;
      final x = math.min(width - labelWidth, col * width / cols);
      if (x < lastEnd) continue;
      lastEnd = x + labelWidth + 3;
      labels.add(
        Positioned(
          left: x,
          child: Text(
            widget.zh ? '$month月' : _names[month - 1],
            style: _caption,
          ),
        ),
      );
    }
    return Stack(children: labels);
  }
}

class _HeatmapPainter extends CustomPainter {
  const _HeatmapPainter(this.points, this.cols, this.hover);
  final List<SidebarDayPoint> points;
  final int cols;
  final int? hover;

  @override
  void paint(Canvas canvas, Size size) {
    final pitch = size.width / cols;
    final paint = Paint();
    for (var i = 0; i < points.length; i++) {
      final rect = Rect.fromLTWH(
        (i ~/ 7) * pitch,
        (i % 7) * pitch,
        pitch,
        pitch,
      ).deflate(pitch * 0.1);
      paint.color = i == hover
          ? ObsidianColors.quotaHealthyStart
          : ObsidianColors.heatmapRamp[points[i].level.clamp(0, 4)];
      canvas.drawRRect(
        RRect.fromRectAndRadius(rect, const Radius.circular(2.6)),
        paint,
      );
    }
  }

  @override
  bool shouldRepaint(_HeatmapPainter old) =>
      old.points != points || old.hover != hover;
}

class _BarsPainter extends CustomPainter {
  const _BarsPainter(this.points, this.hover, {required this.cost});
  final List<SidebarDayPoint> points;
  final int? hover;
  final bool cost;

  @override
  void paint(Canvas canvas, Size size) {
    double value(SidebarDayPoint point) =>
        cost ? point.costUsd : point.tokens.toDouble();
    final peak = points.map(value).reduce(math.max);
    final pitch = size.width / points.length;
    final paint = Paint();
    for (var i = 0; i < points.length; i++) {
      final ratio = peak > 0 ? (value(points[i]) / peak).clamp(0.0, 1.0) : 0.0;
      final height = 2 + (size.height - 2) * ratio;
      paint.color = i == hover
          ? ObsidianColors.quotaHealthyStart
          : Color.lerp(
              const Color(0xFF424653),
              const Color(0xFFF3F5FA),
              math.sqrt(ratio),
            )!;
      final rect = Rect.fromLTWH(
        (i + 0.16) * pitch,
        size.height - height,
        pitch * 0.68,
        height,
      );
      canvas.drawRRect(
        RRect.fromRectAndRadius(rect, Radius.circular(math.min(3, pitch / 4))),
        paint,
      );
    }
  }

  @override
  bool shouldRepaint(_BarsPainter old) =>
      old.points != points || old.hover != hover || old.cost != cost;
}

class _CumulativeAreaPainter extends CustomPainter {
  const _CumulativeAreaPainter({
    required this.series,
    required this.hoveredIndex,
  });

  final List<SidebarDayPoint> series;
  final int? hoveredIndex;

  @override
  void paint(Canvas canvas, Size size) {
    if (series.length < 2) return;
    final maxTokens = series.last.tokens;
    final linePath = Path();
    final fillPath = Path();
    const topPad = 10.0;
    const bottomPad = 6.0;
    final plotH = size.height - topPad - bottomPad;

    Offset pointAt(int i) {
      final x = (i / (series.length - 1)) * size.width;
      final ratio = maxTokens > 0
          ? (series[i].tokens / maxTokens).clamp(0.0, 1.0)
          : 0.0;
      final y = topPad + plotH * (1.0 - ratio);
      return Offset(x, y);
    }

    final first = pointAt(0);
    linePath.moveTo(first.dx, first.dy);
    fillPath.moveTo(first.dx, size.height - bottomPad);
    fillPath.lineTo(first.dx, first.dy);

    for (var i = 1; i < series.length; i++) {
      final pt = pointAt(i);
      linePath.lineTo(pt.dx, pt.dy);
      fillPath.lineTo(pt.dx, pt.dy);
    }

    fillPath.lineTo(size.width, size.height - bottomPad);
    fillPath.close();

    canvas.drawPath(
      fillPath,
      Paint()
        ..shader = LinearGradient(
          begin: Alignment.topCenter,
          end: Alignment.bottomCenter,
          colors: <Color>[
            ObsidianColors.quotaHealthyStart.withValues(alpha: 0.25),
            ObsidianColors.quotaHealthyStart.withValues(alpha: 0.01),
          ],
        ).createShader(Rect.fromLTWH(0, 0, size.width, size.height)),
    );
    canvas.drawPath(
      linePath,
      Paint()
        ..style = PaintingStyle.stroke
        ..strokeWidth = 1.8
        ..strokeCap = StrokeCap.round
        ..color = ObsidianColors.textPrimary.withValues(alpha: 0.9),
    );

    if (hoveredIndex != null &&
        hoveredIndex! >= 0 &&
        hoveredIndex! < series.length) {
      final pt = pointAt(hoveredIndex!);
      canvas.drawLine(
        Offset(pt.dx, topPad),
        Offset(pt.dx, size.height - bottomPad),
        Paint()
          ..color = ObsidianColors.borderMedium
          ..strokeWidth = 1,
      );
      canvas.drawCircle(
        pt,
        4.2,
        Paint()..color = ObsidianColors.quotaHealthyStart,
      );
      canvas.drawCircle(pt, 2.0, Paint()..color = Colors.white);
    }
  }

  @override
  bool shouldRepaint(covariant _CumulativeAreaPainter oldDelegate) {
    return oldDelegate.series != series ||
        oldDelegate.hoveredIndex != hoveredIndex;
  }
}
