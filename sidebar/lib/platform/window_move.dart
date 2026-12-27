import 'package:material_ui/material_ui.dart';

abstract interface class WindowMover {
  void prepareMove(Offset local);
  void move(Offset local);
  void finishMove({bool cancel = false});
  void resetPosition();
  bool get moving;
}

/// Competes in the gesture arena with the child's tap. Input fields and
/// action buttons are siblings, so selecting text never moves the window.
class MoveHandle extends StatelessWidget {
  const MoveHandle({super.key, required this.mover, required this.child});
  final WindowMover? mover;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    final m = mover;
    if (m == null) return child;
    return TextFieldTapRegion(
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        excludeFromSemantics: true,
        onPanDown: (event) => m.prepareMove(event.globalPosition),
        onPanStart: (event) => m.move(event.globalPosition),
        onPanUpdate: (event) => m.move(event.globalPosition),
        onPanEnd: (_) => m.finishMove(),
        onPanCancel: () => m.finishMove(cancel: true),
        child: child,
      ),
    );
  }
}

/// Store the centre of the compact handle relative to its display, so
/// resizing the panel or changing the scale does not change its location.
class WindowAnchor {
  const WindowAnchor(this.display, this.x, this.y, this.top);
  final int display;
  final double x, y;
  final bool top;

  static WindowAnchor? decode(Object? value) {
    if (value case [int display, num x, num y, bool top]) {
      return WindowAnchor(display, x.toDouble(), y.toDouble(), top);
    }
    return null;
  }

  List<Object> encode() => [display, x, y, top];

  Rect place(Rect area, Size size, double handleHeight) {
    final left = area.left + x * area.width - size.width / 2;
    final dy = top ? handleHeight / 2 : size.height - handleHeight / 2;
    final upper = area.top + y * area.height - dy;
    return Rect.fromLTWH(
      left.clamp(area.left, area.right - size.width),
      upper.clamp(area.top, area.bottom - size.height),
      size.width,
      size.height,
    );
  }
}
