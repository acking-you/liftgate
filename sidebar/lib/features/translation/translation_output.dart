import 'dart:math' as math;

import 'package:material_ui/material_ui.dart';

import '../../theme/desktop_theme.dart';

/// Never animate the text itself. The first delta replaces the painter in
/// the same frame, including when the user prefers reduced motion.
class TranslationOutput extends StatefulWidget {
  const TranslationOutput({
    super.key,
    required this.text,
    required this.busy,
    required this.hint,
    required this.previousText,
    required this.previousLabel,
  });
  final String text, hint, previousLabel;
  final String? previousText;
  final bool busy;

  @override
  State<TranslationOutput> createState() => _TranslationOutputState();
}

class _TranslationOutputState extends State<TranslationOutput> {
  final _scroll = ScrollController(keepScrollOffset: false);

  void _follow() {
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted || !_scroll.hasClients) return;
      final position = _scroll.position;
      if (position.extentAfter > 0 && !position.isScrollingNotifier.value) {
        _scroll.jumpTo(position.maxScrollExtent);
      }
    });
  }

  @override
  void initState() {
    super.initState();
    if (widget.busy) _follow();
  }

  @override
  void didUpdateWidget(TranslationOutput old) {
    super.didUpdateWidget(old);
    if (old.text != widget.text &&
        (!_scroll.hasClients || _scroll.position.extentAfter <= 2)) {
      _follow();
    }
  }

  @override
  void dispose() {
    _scroll.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final previous = widget.previousText;
    if (previous == null && widget.text.isEmpty) {
      if (widget.busy) return const _WaitingWave();
      return Align(
        alignment: Alignment.topLeft,
        child: Text(
          widget.hint,
          style: context.body.copyWith(color: context.colors.onSurfaceVariant),
        ),
      );
    }
    return SingleChildScrollView(
      controller: _scroll,
      child: SelectionArea(
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            if (previous != null) ...[
              Text(widget.previousLabel, style: context.caption),
              Text(previous, style: context.body),
              const Divider(height: 14),
            ],
            if (widget.text.isNotEmpty)
              Text(
                widget.text,
                style: context.body.copyWith(fontSize: 15, height: 1.45),
              )
            else if (widget.busy)
              const SizedBox(height: 36, child: _WaitingWave()),
          ],
        ),
      ),
    );
  }
}

class _WaitingWave extends StatefulWidget {
  const _WaitingWave();
  @override
  State<_WaitingWave> createState() => _WaitingWaveState();
}

class _WaitingWaveState extends State<_WaitingWave>
    with SingleTickerProviderStateMixin {
  late final _phase = AnimationController(
    vsync: this,
    duration: const Duration(milliseconds: 3200),
  );

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (MediaQuery.disableAnimationsOf(context)) {
      _phase.stop();
    } else if (!_phase.isAnimating) {
      _phase.repeat();
    }
  }

  @override
  void dispose() {
    _phase.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => RepaintBoundary(
    child: CustomPaint(
      painter: _WavePainter(
        _phase,
        context.colors.primary,
        context.colors.secondary,
      ),
      child: const SizedBox.expand(),
    ),
  );
}

/// Two crossing ribbons share the same endpoints. A soft highlight follows
/// the moving crest. Only this small canvas repaints during inference.
class _WavePainter extends CustomPainter {
  _WavePainter(this.phase, this.blue, this.accent) : super(repaint: phase);
  final Animation<double> phase;
  final Color blue, accent;

  @override
  void paint(Canvas canvas, Size size) {
    if (size.isEmpty) return;
    const tau = 2 * math.pi;
    final t = phase.value * tau;
    final w = size.width, mid = size.height * .46;
    final bright = Color.lerp(blue, const Color(0xff61c9f8), .62)!;
    final peak = .5 - .34 * math.cos(t);
    final paint = Paint()
      ..style = PaintingStyle.stroke
      ..strokeCap = StrokeCap.round;
    for (var i = 0; i < 9; i++) {
      final k = i / 8;
      final edge = (2 * k - 1).abs();
      final color = Color.lerp(accent, blue, k)!;
      final strength = .14 + .7 * math.pow(edge, 5).toDouble();
      paint
        ..strokeWidth = .75 + .6 * edge
        ..shader = LinearGradient(
          colors: [
            color.withValues(alpha: 0),
            color.withValues(alpha: .46 * strength),
            bright.withValues(alpha: strength),
            color.withValues(alpha: .46 * strength),
            color.withValues(alpha: 0),
          ],
          stops: [0, peak * .6, peak, peak + (1 - peak) * .4, 1],
        ).createShader(Offset.zero & size);
      final path = Path()..moveTo(0, mid);
      for (var j = 1; j <= 144; j++) {
        final u = j / 144;
        final envelope = math.sin(math.pi * u);
        final carrier = math.sin(tau * 1.75 * u - t + 2.4 * k);
        final ripple = math.sin(tau * 2.75 * u + t + 1.6 * k);
        final amplitude =
            math.min(1.0, size.height / 70) *
            (15 + 6 * math.cos(tau * u - 2 * t));
        path.lineTo(
          w * u,
          mid + envelope * envelope * amplitude * (carrier + .42 * ripple),
        );
      }
      canvas.drawPath(path, paint);
    }
  }

  @override
  bool shouldRepaint(_WavePainter old) =>
      old.phase != phase || old.blue != blue || old.accent != accent;
}
