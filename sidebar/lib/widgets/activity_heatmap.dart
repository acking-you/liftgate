import 'dart:math' as math;

import 'package:material_ui/material_ui.dart';

import '../models/sidebar_models.dart';
import '../theme/obsidian_theme.dart';

class ActivityHeatmapSection extends StatefulWidget {
  const ActivityHeatmapSection({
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
  State<ActivityHeatmapSection> createState() => _ActivityHeatmapSectionState();
}

class _ActivityHeatmapSectionState extends State<ActivityHeatmapSection> {
  String? _hoverSummary;
  int? _hoveredCellIndex;
  int? _hoveredBarIndex;

  @override
  void didUpdateWidget(covariant ActivityHeatmapSection oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.mode != widget.mode || oldWidget.usage != widget.usage) {
      _hoverSummary = null;
      _hoveredCellIndex = null;
      _hoveredBarIndex = null;
    }
  }

  @override
  Widget build(BuildContext context) {
    final zh = widget.zh;
    if (!widget.usage.hasSeries) {
      return Text(
        zh
            ? '用量历史暂不可用，请稍后刷新。'
            : 'Usage history is unavailable. Try refreshing later.',
        style: const TextStyle(
          color: ObsidianColors.textSecondary,
          fontSize: 12,
        ),
      );
    }
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: <Widget>[
        Row(
          children: <Widget>[
            Text(
              zh ? 'Token 活动' : 'Token Activity',
              style: const TextStyle(
                color: ObsidianColors.textPrimary,
                fontSize: 13.5,
                fontWeight: FontWeight.w600,
              ),
            ),
            const SizedBox(width: 10),
            Expanded(
              child: Text(
                _hoverSummary ?? '',
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: const TextStyle(
                  color: ObsidianColors.textSecondary,
                  fontSize: 11,
                  fontFeatures: tabularDigits,
                ),
              ),
            ),
            _ModeToggle(
              mode: widget.mode,
              zh: zh,
              onChanged: widget.onModeChanged,
            ),
          ],
        ),
        const SizedBox(height: 10),
        switch (widget.mode) {
          ActivityMode.daily => _buildDailyHeatmap(),
          ActivityMode.weekly => _buildWeeklyChart(),
          ActivityMode.cumulative => _buildCumulativeChart(),
        },
      ],
    );
  }

  Widget _buildDailyHeatmap() {
    final cells = widget.usage.heatmap;
    if (cells.isEmpty) {
      return const SizedBox(height: 104);
    }
    const rows = 7;
    final cols = (cells.length / rows).ceil();

    // Compute month labels anchored to the first column where each month appears.
    final monthLabels = <int, String>{};
    int? prevMonth;
    for (var col = 0; col < cols; col++) {
      final firstIdx = col * rows;
      if (firstIdx >= cells.length) break;
      final m = cells[firstIdx].month;
      if (m != prevMonth && col >= 1) {
        monthLabels[col] = widget.zh ? '$m月' : _enMonth(m);
        prevMonth = m;
      } else {
        prevMonth ??= m;
      }
    }

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: <Widget>[
        LayoutBuilder(
          builder: (context, constraints) {
            final width = constraints.maxWidth;
            const gridHeight = 86.0;
            return MouseRegion(
              onHover: (event) {
                if (width <= 0 || cols <= 0) return;
                final col = ((event.localPosition.dx / width) * cols)
                    .floor()
                    .clamp(0, cols - 1);
                final row = ((event.localPosition.dy / gridHeight) * rows)
                    .floor()
                    .clamp(0, rows - 1);
                final idx = col * rows + row;
                if (idx >= 0 &&
                    idx < cells.length &&
                    idx != _hoveredCellIndex) {
                  final c = cells[idx];
                  setState(() {
                    _hoveredCellIndex = idx;
                    _hoverSummary =
                        '${c.dateIso} · ${formatCompactTokens(c.tokens)} · ${formatUsd(c.costUsd)}';
                  });
                }
              },
              onExit: (_) {
                if (_hoveredCellIndex != null || _hoverSummary != null) {
                  setState(() {
                    _hoveredCellIndex = null;
                    _hoverSummary = null;
                  });
                }
              },
              child: SizedBox(
                width: width,
                height: gridHeight,
                child: CustomPaint(
                  painter: _HeatmapPainter(
                    cells: cells,
                    cols: cols,
                    hoveredIndex: _hoveredCellIndex,
                  ),
                ),
              ),
            );
          },
        ),
        const SizedBox(height: 6),
        LayoutBuilder(
          builder: (context, constraints) {
            final colWidth = cols > 0 ? constraints.maxWidth / cols : 16.0;
            return SizedBox(
              height: 14,
              child: Stack(
                clipBehavior: Clip.none,
                children: <Widget>[
                  for (final entry in monthLabels.entries)
                    Positioned(
                      left: (entry.key * colWidth).clamp(
                        0.0,
                        math.max(0.0, constraints.maxWidth - 28),
                      ),
                      child: Text(
                        entry.value,
                        style: const TextStyle(
                          color: ObsidianColors.textMuted,
                          fontSize: 10,
                          fontFeatures: tabularDigits,
                        ),
                      ),
                    ),
                ],
              ),
            );
          },
        ),
      ],
    );
  }

  Widget _buildWeeklyChart() {
    final series = widget.usage.weeklySeries;
    if (series.isEmpty) return const SizedBox(height: 106);

    return LayoutBuilder(
      builder: (context, constraints) {
        final width = constraints.maxWidth;
        const chartHeight = 104.0;
        return MouseRegion(
          onHover: (event) {
            if (width <= 0) return;
            final idx = ((event.localPosition.dx / width) * series.length)
                .floor()
                .clamp(0, series.length - 1);
            if (idx != _hoveredBarIndex) {
              final p = series[idx];
              setState(() {
                _hoveredBarIndex = idx;
                _hoverSummary =
                    '${p.dateIso} · ${formatCompactTokens(p.tokens)} · ${formatUsd(p.costUsd)}';
              });
            }
          },
          onExit: (_) {
            if (_hoveredBarIndex != null || _hoverSummary != null) {
              setState(() {
                _hoveredBarIndex = null;
                _hoverSummary = null;
              });
            }
          },
          child: SizedBox(
            width: width,
            height: chartHeight,
            child: CustomPaint(
              painter: _WeeklyBarsPainter(
                series: series,
                hoveredIndex: _hoveredBarIndex,
              ),
            ),
          ),
        );
      },
    );
  }

  Widget _buildCumulativeChart() {
    final series = widget.usage.cumulativeSeries;
    if (series.isEmpty) return const SizedBox(height: 106);

    return LayoutBuilder(
      builder: (context, constraints) {
        final width = constraints.maxWidth;
        const chartHeight = 104.0;
        return MouseRegion(
          onHover: (event) {
            if (width <= 0) return;
            final idx = ((event.localPosition.dx / width) * series.length)
                .floor()
                .clamp(0, series.length - 1);
            if (idx != _hoveredBarIndex) {
              final p = series[idx];
              setState(() {
                _hoveredBarIndex = idx;
                _hoverSummary =
                    '${p.dateIso} · ${formatCompactTokens(p.tokens)} · ${formatUsd(p.costUsd)}';
              });
            }
          },
          onExit: (_) {
            if (_hoveredBarIndex != null || _hoverSummary != null) {
              setState(() {
                _hoveredBarIndex = null;
                _hoverSummary = null;
              });
            }
          },
          child: SizedBox(
            width: width,
            height: chartHeight,
            child: CustomPaint(
              painter: _CumulativeAreaPainter(
                series: series,
                hoveredIndex: _hoveredBarIndex,
              ),
            ),
          ),
        );
      },
    );
  }

  static String _enMonth(int m) {
    const names = <String>[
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
    return names[(m - 1).clamp(0, 11)];
  }
}

class _ModeToggle extends StatelessWidget {
  const _ModeToggle({
    required this.mode,
    required this.zh,
    required this.onChanged,
  });

  final ActivityMode mode;
  final bool zh;
  final ValueChanged<ActivityMode> onChanged;

  @override
  Widget build(BuildContext context) {
    return Container(
      padding: const EdgeInsets.all(2),
      decoration: BoxDecoration(
        color: ObsidianColors.chipIdle,
        borderRadius: BorderRadius.circular(14),
        border: Border.all(color: ObsidianColors.borderSubtle, width: 0.8),
      ),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: <Widget>[
          _pill(ActivityMode.daily, zh ? '每天' : 'Daily'),
          _pill(ActivityMode.weekly, zh ? '每周' : 'Weekly'),
          _pill(ActivityMode.cumulative, zh ? '累计' : 'Total'),
        ],
      ),
    );
  }

  Widget _pill(ActivityMode target, String label) {
    final active = mode == target;
    return GestureDetector(
      onTap: () => onChanged(target),
      child: MouseRegion(
        cursor: SystemMouseCursors.click,
        child: AnimatedContainer(
          duration: const Duration(milliseconds: 140),
          padding: const EdgeInsets.symmetric(horizontal: 9, vertical: 3.5),
          decoration: BoxDecoration(
            color: active ? ObsidianColors.chipActive : Colors.transparent,
            borderRadius: BorderRadius.circular(11),
          ),
          child: Text(
            label,
            style: TextStyle(
              color: active
                  ? ObsidianColors.textPrimary
                  : ObsidianColors.textMuted,
              fontSize: 11,
              fontWeight: active ? FontWeight.w600 : FontWeight.w500,
            ),
          ),
        ),
      ),
    );
  }
}

class _HeatmapPainter extends CustomPainter {
  const _HeatmapPainter({
    required this.cells,
    required this.cols,
    required this.hoveredIndex,
  });

  final List<SidebarDayPoint> cells;
  final int cols;
  final int? hoveredIndex;

  @override
  void paint(Canvas canvas, Size size) {
    if (cells.isEmpty || cols <= 0) return;
    const rows = 7;
    const gap = 3.0;
    final cellW = (size.width - gap * (cols - 1)) / cols;
    final cellH = (size.height - gap * (rows - 1)) / rows;
    final cellSide = math.min(cellW, cellH).clamp(4.0, 12.0);
    final totalW = cellSide * cols + gap * (cols - 1);
    final totalH = cellSide * rows + gap * (rows - 1);
    final offsetX = (size.width - totalW) / 2;
    final offsetY = (size.height - totalH) / 2;

    for (var idx = 0; idx < cells.length; idx++) {
      final cell = cells[idx];
      final col = idx ~/ rows;
      final row = idx % rows;
      final x = offsetX + col * (cellSide + gap);
      final y = offsetY + row * (cellSide + gap);

      // Soft left-edge fade matching the sleek reference HUD aesthetic.
      final fade = col < 5 ? (0.18 + 0.164 * col) : 1.0;
      final levelColor = ObsidianColors.heatmapRamp[cell.level.clamp(0, 4)];
      final isHovered = hoveredIndex == idx;

      final rect = RRect.fromRectAndRadius(
        Rect.fromLTWH(x, y, cellSide, cellSide),
        const Radius.circular(2.6),
      );
      canvas.drawRRect(
        rect,
        Paint()
          ..color = isHovered
              ? ObsidianColors.quotaHealthyStart
              : levelColor.withValues(alpha: fade),
      );
      if (isHovered) {
        canvas.drawRRect(
          rect,
          Paint()
            ..style = PaintingStyle.stroke
            ..strokeWidth = 1.1
            ..color = Colors.white,
        );
      }
    }
  }

  @override
  bool shouldRepaint(covariant _HeatmapPainter oldDelegate) {
    return oldDelegate.cells != cells ||
        oldDelegate.cols != cols ||
        oldDelegate.hoveredIndex != hoveredIndex;
  }
}

class _WeeklyBarsPainter extends CustomPainter {
  const _WeeklyBarsPainter({required this.series, required this.hoveredIndex});

  final List<SidebarDayPoint> series;
  final int? hoveredIndex;

  @override
  void paint(Canvas canvas, Size size) {
    if (series.isEmpty) return;
    var maxTokens = 0;
    for (final w in series) {
      if (w.tokens > maxTokens) maxTokens = w.tokens;
    }
    const gap = 4.0;
    final count = series.length;
    final barW = ((size.width - gap * (count - 1)) / count).clamp(4.0, 16.0);
    final startX = (size.width - (barW * count + gap * (count - 1))) / 2;

    for (var i = 0; i < count; i++) {
      final w = series[i];
      final ratio = maxTokens > 0
          ? (w.tokens / maxTokens).clamp(0.0, 1.0)
          : 0.0;
      final h = ratio <= 0
          ? 3.0
          : (6.0 + (size.height - 14.0) * math.pow(ratio, 0.75)).clamp(
              6.0,
              size.height - 8,
            );
      final x = startX + i * (barW + gap);
      final y = size.height - 4 - h;
      final isHovered = hoveredIndex == i;
      final color = isHovered
          ? ObsidianColors.quotaHealthyStart
          : Color.lerp(
              const Color(0xFF3E4250),
              const Color(0xFFF0F3FA),
              ratio,
            )!;
      canvas.drawRRect(
        RRect.fromRectAndCorners(
          Rect.fromLTWH(x, y, barW, h),
          topLeft: const Radius.circular(3.5),
          topRight: const Radius.circular(3.5),
          bottomLeft: const Radius.circular(1.5),
          bottomRight: const Radius.circular(1.5),
        ),
        Paint()..color = color,
      );
    }
  }

  @override
  bool shouldRepaint(covariant _WeeklyBarsPainter oldDelegate) {
    return oldDelegate.series != series ||
        oldDelegate.hoveredIndex != hoveredIndex;
  }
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
