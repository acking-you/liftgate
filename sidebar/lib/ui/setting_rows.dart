import 'package:cupertino_ui/cupertino_ui.dart'
    show CupertinoSwitch, CupertinoSlidingSegmentedControl;
import 'package:material_ui/material_ui.dart';

import '../theme/desktop_theme.dart';
import 'panel_button.dart';

class SettingToggle extends StatelessWidget {
  const SettingToggle(this.label, this.value, this.change, {super.key});
  final String label;
  final bool value;
  final ValueChanged<bool> change;

  @override
  Widget build(BuildContext context) {
    final control = context.mac
        ? CupertinoSwitch(
            value: value,
            onChanged: change,
            activeTrackColor: context.colors.primary,
          )
        : Switch(
            value: value,
            onChanged: change,
            materialTapTargetSize: MaterialTapTargetSize.shrinkWrap,
            activeTrackColor: context.colors.primary,
            activeThumbColor: context.colors.onPrimary,
            inactiveTrackColor: Colors.transparent,
            inactiveThumbColor: context.colors.onSurfaceVariant,
          );
    return Semantics(
      toggled: value,
      label: label,
      onTap: () => change(!value),
      excludeSemantics: true,
      child: PanelButton(
        onTap: () => change(!value),
        child: Row(
          spacing: 8,
          children: [
            Expanded(child: Text(label)),
            SizedBox(
              width: context.mac ? 34 : 42,
              height: 23,
              child: FittedBox(child: ExcludeFocus(child: control)),
            ),
          ],
        ),
      ),
    );
  }
}

class SettingChoice<T> extends StatelessWidget {
  const SettingChoice(
    this.label,
    this.value,
    this.items,
    this.change, {
    super.key,
  });
  final String label;
  final T value;
  final Map<T, String> items;
  final ValueChanged<T> change;
  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.symmetric(horizontal: 9, vertical: 6),
    child: Row(
      spacing: 10,
      children: [
        Expanded(child: Text(label)),
        SizedBox(
          width: 132,
          child: PopupMenuButton<T>(
            tooltip: label,
            initialValue: value,
            onSelected: change,
            color: context.colors.surfaceContainer,
            elevation: 5,
            shape: RoundedRectangleBorder(
              borderRadius: BorderRadius.circular(8),
            ),
            itemBuilder: (context) => [
              for (final option in items.entries)
                PopupMenuItem(
                  value: option.key,
                  height: 32,
                  child: Text(option.value, style: context.body),
                ),
            ],
            child: DecoratedBox(
              decoration: BoxDecoration(
                color: context.colors.surfaceContainer,
                border: Border.all(color: context.colors.outlineVariant),
                borderRadius: BorderRadius.circular(context.mac ? 6 : 4),
              ),
              child: Padding(
                padding: const EdgeInsets.symmetric(horizontal: 9, vertical: 5),
                child: Row(
                  mainAxisAlignment: MainAxisAlignment.spaceBetween,
                  spacing: 10,
                  children: [
                    Flexible(
                      child: Text(
                        items[value]!,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                      ),
                    ),
                    SymbolIcon.down.icon(context, size: 12),
                  ],
                ),
              ),
            ),
          ),
        ),
      ],
    ),
  );
}

class PanelSegments<T extends Object> extends StatelessWidget {
  const PanelSegments(this.mode, this.labels, this.onChanged, {super.key});
  final T mode;
  final Map<T, String> labels;
  final ValueChanged<T> onChanged;

  @override
  Widget build(BuildContext context) {
    return context.mac
        ? CupertinoSlidingSegmentedControl<T>(
            groupValue: mode,
            backgroundColor: context.colors.outlineVariant,
            thumbColor: context.colors.surfaceContainer,
            children: {
              for (final entry in labels.entries)
                entry.key: Text(
                  entry.value,
                  style: context.caption.copyWith(
                    color: context.colors.onSurface,
                    fontWeight: FontWeight.w500,
                  ),
                ),
            },
            onValueChanged: (next) {
              if (next != null) onChanged(next);
            },
          )
        : Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              for (final entry in labels.entries)
                PanelButton(
                  onTap: entry.key == mode ? null : () => onChanged(entry.key),
                  child: Column(
                    spacing: 4,
                    children: [
                      Text(
                        entry.value,
                        style: context.caption.copyWith(
                          color: mode == entry.key
                              ? context.colors.onSurface
                              : null,
                        ),
                      ),
                      Container(
                        width: 17,
                        height: 3,
                        decoration: BoxDecoration(
                          color: mode == entry.key
                              ? context.colors.primary
                              : Colors.transparent,
                          borderRadius: BorderRadius.circular(2),
                        ),
                      ),
                    ],
                  ),
                ),
            ],
          );
  }
}
