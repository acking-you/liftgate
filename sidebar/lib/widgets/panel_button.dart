import 'package:flutter/gestures.dart';
import 'package:material_ui/material_ui.dart';

import '../theme/obsidian_theme.dart';

/// A compact desktop button with built-in keyboard, focus and hover behavior.
class PanelButton extends StatelessWidget {
  const PanelButton({
    super.key,
    required this.child,
    required this.onTap,
    this.selected = false,
    this.circle = false,
    this.tooltip,
  });

  final Widget child;
  final VoidCallback? onTap;
  final bool selected, circle;
  final String? tooltip;

  @override
  Widget build(BuildContext context) {
    final button = TextButton(
      onPressed: onTap,
      style: TextButton.styleFrom(
        shape: circle ? const CircleBorder() : const StadiumBorder(),
        side: BorderSide(
          color: selected
              ? ObsidianColors.borderActive
              : ObsidianColors.borderSubtle,
          width: 0.9,
        ),
        foregroundColor: selected
            ? (circle
                  ? ObsidianColors.quotaHealthyStart
                  : ObsidianColors.textPrimary)
            : ObsidianColors.textSecondary,
        backgroundColor: selected
            ? ObsidianColors.chipActive
            : ObsidianColors.chipIdle,
        overlayColor: ObsidianColors.textPrimary,
        textStyle: Theme.of(context).textTheme.labelMedium
            ?.copyWith(fontSize: 11.5, fontWeight: FontWeight.w600),
        padding: circle
            ? EdgeInsets.zero
            : const EdgeInsets.symmetric(horizontal: 10, vertical: 4),
        minimumSize: circle ? const Size.square(28) : const Size(0, 25),
        fixedSize: circle ? const Size.square(28) : null,
        tapTargetSize: MaterialTapTargetSize.shrinkWrap,
        visualDensity: VisualDensity.standard,
      ),
      child: child,
    );
    return tooltip == null ? button : Tooltip(message: tooltip!, child: button);
  }
}

class PanelPopover extends StatelessWidget {
  const PanelPopover({
    super.key,
    required this.title,
    required this.icon,
    required this.close,
    required this.children,
    this.hint,
  });
  final String title;
  final IconData icon;
  final String? hint;
  final VoidCallback close;
  final List<Widget> children;

  @override
  Widget build(BuildContext context) => Container(
    width: 350,
    padding: const EdgeInsets.all(15),
    decoration: BoxDecoration(
      color: const Color(0xFA14161D),
      borderRadius: BorderRadius.circular(16),
      border: Border.all(color: ObsidianColors.borderMedium),
      boxShadow: const [
        BoxShadow(color: Colors.black54, blurRadius: 24, offset: Offset(0, 10)),
      ],
    ),
    child: Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Row(
          spacing: 7,
          children: [
            Icon(icon, size: 15, color: ObsidianColors.quotaHealthyStart),
            Expanded(
              child: Text(
                title,
                style: const TextStyle(
                  fontSize: 13,
                  fontWeight: FontWeight.w600,
                ),
              ),
            ),
            if (hint != null)
              Text(
                hint!,
                style: const TextStyle(
                  color: ObsidianColors.textMuted,
                  fontSize: 10.5,
                ),
              ),
            PanelButton(
              circle: true,
              onTap: close,
              tooltip: MaterialLocalizations.of(context).closeButtonTooltip,
              child: const Icon(Icons.close_rounded, size: 15),
            ),
          ],
        ),
        const SizedBox(height: 12),
        ...children,
      ],
    ),
  );
}

/// Let a conventional mouse wheel move a horizontal strip. At either end
/// the outer view can still scroll vertically. Trackpad deltas stay native.
class PanelStrip extends StatelessWidget {
  const PanelStrip({super.key, required this.children});
  final List<Widget> children;

  @override
  Widget build(BuildContext context) => SingleChildScrollView(
    scrollDirection: Axis.horizontal,
    child: Builder(
      builder: (context) {
        final position = Scrollable.of(context, axis: Axis.horizontal).position;
        return Listener(
          behavior: HitTestBehavior.opaque,
          onPointerSignal: (event) {
            if (event is! PointerScrollEvent || event.scrollDelta.dx != 0) {
              return;
            }
            final delta = event.scrollDelta.dy;
            if (delta < 0 && position.extentBefore == 0 ||
                delta > 0 && position.extentAfter == 0) {
              return;
            }
            GestureBinding.instance.pointerSignalResolver.register(
              event,
              (_) => position.pointerScroll(delta),
            );
          },
          child: Row(spacing: 6, children: children),
        );
      },
    ),
  );
}
