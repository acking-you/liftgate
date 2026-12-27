import 'package:material_ui/material_ui.dart';

import '../theme/desktop_theme.dart';

import 'panel_button.dart';

/// Shared one- or two-line destination with a single keyboard and mouse target.
class PanelRow extends StatelessWidget {
  const PanelRow({
    super.key,
    required this.title,
    required this.onTap,
    this.leading,
    this.badge,
    this.trailing,
    this.subtitle,
    this.tooltip,
    this.warning = false,
  });
  final String title;
  final String? subtitle, tooltip;
  final VoidCallback onTap;
  final Widget? leading, badge, trailing;
  final bool warning;

  @override
  Widget build(BuildContext context) {
    final detail = subtitle;
    return PanelButton(
      onTap: onTap,
      tooltip: tooltip,
      padding: EdgeInsets.symmetric(
        horizontal: 10,
        vertical: leading == null ? 7 : 9,
      ),
      child: Row(
        spacing: 10,
        children: [
          ?leading,
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              spacing: 2,
              children: [
                Row(
                  spacing: 5,
                  children: [
                    Flexible(
                      child: Text(
                        title,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: leading == null
                            ? context.body
                            : context.body.copyWith(
                                fontWeight: FontWeight.w600,
                              ),
                      ),
                    ),
                    ?badge,
                  ],
                ),
                if (detail != null && detail.isNotEmpty)
                  Text(
                    detail,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: warning
                        ? context.caption.copyWith(color: context.warning)
                        : context.caption,
                  ),
              ],
            ),
          ),
          ?trailing,
        ],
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
