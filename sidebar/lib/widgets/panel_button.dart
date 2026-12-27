import 'package:material_ui/material_ui.dart';

import '../theme/desktop_theme.dart';

/// One focusable hit target per row. The icon and label never compete for taps.
class PanelButton extends StatelessWidget {
  const PanelButton({
    super.key,
    required this.child,
    required this.onTap,
    this.tooltip,
    this.padding = const EdgeInsets.symmetric(horizontal: 8, vertical: 6),
    this.selected = false,
    this.radius,
  });
  final Widget child;
  final VoidCallback? onTap;
  final String? tooltip;
  final EdgeInsets padding;
  final bool selected;
  final double? radius;

  @override
  Widget build(BuildContext context) {
    final shape = BorderRadius.circular(radius ?? (context.mac ? 7 : 4));
    final button = Semantics(
      button: true,
      enabled: onTap != null,
      child: Material(
        color: selected ? context.colors.primaryContainer : Colors.transparent,
        borderRadius: shape,
        child: InkWell(
          onTap: onTap,
          borderRadius: shape,
          mouseCursor: onTap == null
              ? SystemMouseCursors.basic
              : SystemMouseCursors.click,
          highlightColor: context.colors.primary.withValues(alpha: .13),
          child: Padding(padding: padding, child: child),
        ),
      ),
    );
    return tooltip == null ? button : Tooltip(message: tooltip!, child: button);
  }
}

class Command extends StatelessWidget {
  const Command(
    this.icon,
    this.label,
    this.action, {
    super.key,
    this.active = false,
    this.busy = false,
  });
  final SymbolIcon icon;
  final String label;
  final VoidCallback action;
  final bool active, busy;
  @override
  Widget build(BuildContext context) {
    final side = context.mac ? 30.0 : 34.0;
    return SizedBox.square(
      dimension: side,
      child: PanelButton(
        tooltip: label,
        onTap: busy ? null : action,
        padding: EdgeInsets.zero,
        child: Center(
          child: busy
              ? const SizedBox.square(
                  dimension: 14,
                  child: CircularProgressIndicator(strokeWidth: 1.6),
                )
              : icon.icon(
                  context,
                  color: active
                      ? context.colors.primary
                      : context.colors.onSurface,
                ),
        ),
      ),
    );
  }
}

class SectionLabel extends StatelessWidget {
  const SectionLabel(this.label, {super.key, this.trailing});
  final String label;
  final String? trailing;
  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.fromLTRB(10, 14, 10, 6),
    child: Row(
      children: [
        Expanded(
          child: Text(
            label,
            style: context.caption.copyWith(fontWeight: FontWeight.w600),
          ),
        ),
        if (trailing != null) Text(trailing!, style: context.caption),
      ],
    ),
  );
}

class ValueRow extends StatelessWidget {
  const ValueRow(this.label, this.value, {super.key});
  final String label, value;
  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 6),
    child: Row(
      children: [
        Expanded(
          child: Text(
            label,
            style: context.body.copyWith(
              color: context.colors.onSurfaceVariant,
            ),
          ),
        ),
        Expanded(
          child: SelectableText(
            value,
            style: context.body.copyWith(fontFeatures: tabularDigits),
            textAlign: TextAlign.end,
          ),
        ),
      ],
    ),
  );
}
