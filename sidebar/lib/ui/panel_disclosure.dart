import 'package:material_ui/material_ui.dart';

/// Reveal the opened section inside the panel, leaving the toolbar and footer
/// in place. A section taller than the viewport starts at its own heading.
class PanelDisclosure extends StatelessWidget {
  const PanelDisclosure({
    super.key,
    required this.title,
    required this.children,
    this.subtitle,
    this.initiallyExpanded = false,
  });

  final Widget title;
  final Widget? subtitle;
  final List<Widget> children;
  final bool initiallyExpanded;

  @override
  Widget build(BuildContext context) => ExpansionTile(
    dense: true,
    tilePadding: const EdgeInsets.symmetric(horizontal: 9),
    title: title,
    subtitle: subtitle,
    initiallyExpanded: initiallyExpanded,
    // Measure the full section in one layout. Animate only the scroll.
    expansionAnimationStyle: AnimationStyle.noAnimation,
    onExpansionChanged: (open) {
      if (!open) return;
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (!context.mounted) return;
        final position = Scrollable.maybeOf(context)?.position;
        if (position == null) return;
        position.ensureVisible(
          context.findRenderObject()!,
          alignmentPolicy: context.size!.height > position.viewportDimension
              ? ScrollPositionAlignmentPolicy.explicit
              : ScrollPositionAlignmentPolicy.keepVisibleAtEnd,
          duration: MediaQuery.disableAnimationsOf(context)
              ? Duration.zero
              : const Duration(milliseconds: 180),
          curve: Curves.easeOutCubic,
        );
      });
    },
    children: children,
  );
}
