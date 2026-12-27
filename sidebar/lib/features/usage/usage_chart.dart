import 'dart:math' as math;

import 'package:material_ui/material_ui.dart';

import '../../theme/desktop_theme.dart';
import '../gateway/format.dart';
import '../gateway/snapshot.dart';

import 'activity_mode.dart';

/// The overview draws only the sparkline. The analytics page uses the same
/// scale with a full-size pointer target and a date/value readout.
class UsagePlot extends StatefulWidget {
  const UsagePlot({
    super.key,
    required this.points,
    required this.zh,
    this.mode,
    this.compact = false,
  });
  final List<SidebarDayPoint> points;
  final ActivityMode? mode;
  final bool zh, compact;
  @override
  State<UsagePlot> createState() => _UsagePlotState();
}

class _UsagePlotState extends State<UsagePlot> {
  int? hover;
  void highlight(int? next) {
    if (hover != next) setState(() => hover = next);
  }

  @override
  Widget build(BuildContext context) {
    final series = widget.points;
    if (series.isEmpty) return const SizedBox.shrink();
    final rows = widget.mode == ActivityMode.daily ? 7 : 1;
    final cols = (series.length / rows).ceil();
    final current = hover == null ? null : series.elementAtOrNull(hover!);
    return LayoutBuilder(
      builder: (context, box) {
        final width = box.maxWidth;
        if (width <= 0) return const SizedBox.shrink();
        final height = widget.compact
            ? 29.0
            : rows == 7
            ? math.min(width / cols * 7, 100.0)
            : widget.mode == null
            ? 50.0
            : 88.0;
        void locate(Offset pos) {
          final x = (pos.dx / width).clamp(0.0, 1.0);
          final col = widget.mode == ActivityMode.cumulative
              ? (x * (cols - 1)).round()
              : (x * cols).floor().clamp(0, cols - 1);
          final index =
              col * rows + (pos.dy / height * rows).floor().clamp(0, rows - 1);
          highlight(index < series.length ? index : null);
        }

        final plot = CustomPaint(
          size: Size(width, height),
          painter: _Plot(series, widget.mode, hover, context.colors),
        );
        if (widget.compact) return plot;
        return Column(
          children: [
            MouseRegion(
              onHover: (e) => locate(e.localPosition),
              onExit: (_) => highlight(null),
              child: GestureDetector(
                behavior: HitTestBehavior.opaque,
                onTapUp: (e) => locate(e.localPosition),
                child: plot,
              ),
            ),
            const SizedBox(height: 5),
            if (current == null)
              Row(
                mainAxisAlignment: MainAxisAlignment.spaceBetween,
                children: [
                  Text(series.first.shortLabel, style: context.caption),
                  Text(series.last.shortLabel, style: context.caption),
                ],
              )
            else
              Text(
                '${current.shortLabel}  ·  ${formatCompactTokens(current.tokens)} tokens  ·  ${formatUsd(current.costUsd)}',
                style: context.caption,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
              ),
          ],
        );
      },
    );
  }
}

class _Plot extends CustomPainter {
  const _Plot(this.points, this.mode, this.hover, this.colors);
  final List<SidebarDayPoint> points;
  final ActivityMode? mode;
  final int? hover;
  final ColorScheme colors;
  @override
  void paint(Canvas canvas, Size size) {
    final paint = Paint();
    if (mode == ActivityMode.cumulative) {
      final extent = math.max(1, points.last.tokens);
      final offsets = [
        for (final (i, p) in points.indexed)
          Offset(
            size.width * i / math.max(1, points.length - 1),
            size.height - 4 - (size.height - 8) * p.tokens / extent,
          ),
      ];
      final path = Path()..addPolygon(offsets, false);
      final area = Path.from(path)
        ..lineTo(size.width, size.height)
        ..lineTo(0, size.height)
        ..close();
      canvas.drawPath(
        area,
        Paint()
          ..shader = LinearGradient(
            begin: Alignment.topCenter,
            end: Alignment.bottomCenter,
            colors: [
              colors.secondary.withValues(alpha: .2),
              colors.secondary.withValues(alpha: .01),
            ],
          ).createShader(Offset.zero & size),
      );
      canvas.drawPath(
        path,
        Paint()
          ..color = colors.secondary
          ..style = PaintingStyle.stroke
          ..strokeWidth = 1.8,
      );
      if (hover != null && hover! < offsets.length) {
        canvas.drawCircle(offsets[hover!], 3.5, paint..color = colors.primary);
      }
      return;
    }
    final grid = mode == ActivityMode.daily;
    final dx = size.width / (grid ? (points.length / 7).ceil() : points.length);
    final dy = size.height / 7;
    double value(SidebarDayPoint p) =>
        mode == null ? p.costUsd : p.tokens.toDouble();
    final maxValue = grid ? 1.0 : points.map(value).reduce(math.max);
    for (final (i, p) in points.indexed) {
      final level = grid
          ? p.level.clamp(0, 4) / 4
          : maxValue > 0
          ? (value(p) / maxValue).clamp(0.0, 1.0)
          : 0.0;
      final h = math.max(1.5, level * size.height);
      final rect = grid
          ? Rect.fromLTWH(i ~/ 7 * dx, i % 7 * dy, dx, dy).deflate(1)
          : Rect.fromLTWH((i + .14) * dx, size.height - h, .72 * dx, h);
      paint.color = hover == i
          ? colors.onSurface
          : level == 0
          ? colors.outlineVariant
          : colors.secondary.withValues(alpha: .25 + .75 * level);
      canvas.drawRRect(
        RRect.fromRectAndRadius(rect, Radius.circular(math.min(2, dx * .25))),
        paint,
      );
    }
  }

  @override
  bool shouldRepaint(_Plot old) =>
      old.colors != colors ||
      old.hover != hover ||
      old.points != points ||
      old.mode != mode;
}
