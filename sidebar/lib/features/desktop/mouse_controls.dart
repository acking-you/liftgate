import 'package:cupertino_ui/cupertino_ui.dart' show CupertinoSlider;
import 'package:material_ui/material_ui.dart';

import '../../theme/desktop_theme.dart';
import '../../ui/setting_rows.dart';
import 'controller.dart';

/// Defaults and individual mice share the same profile and controls.
class MouseControls extends StatelessWidget {
  const MouseControls(
    this.profile,
    this.zh,
    this.edit, {
    super.key,
    this.extra,
  });

  final MapView profile;
  final bool zh;
  final void Function(String, Object) edit;
  final Widget? extra;

  @override
  Widget build(BuildContext context) {
    Widget toggle(String field, String label) =>
        SettingToggle(label, profile[field] == true, (v) => edit(field, v));
    Widget slider(String field, String label, int max, bool enabled) => _Steps(
      label,
      profile[field],
      max,
      enabled ? (v) => edit(field, v) : null,
    );
    final windows = profile['pointer'] == 'windows';
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        slider('pointerSpeed', zh ? '指针速度' : 'Pointer speed', 20, windows),
        if (!windows)
          TextButton(
            onPressed: () => edit('pointer', 'windows'),
            child: Text(zh ? '改用 Windows 线性速度' : 'Use Windows linear speed'),
          ),
        ExpansionTile(
          title: Text(
            zh ? '指针、滚轮与侧键' : 'Pointer, wheel & buttons',
            style: context.body,
          ),
          tilePadding: const EdgeInsets.symmetric(horizontal: 9),
          dense: true,
          children: [
            SettingChoice<String>(
              zh ? '指针加速' : 'Acceleration',
              profile['pointer'],
              {'system': 'macOS', 'windows': zh ? '线性' : 'Linear'},
              (v) => edit('pointer', v),
            ),
            SettingChoice<bool>(
              zh ? '滚轮方向' : 'Scroll direction',
              profile['reverseWheel'],
              const {true: 'Windows', false: 'macOS'},
              (v) => edit('reverseWheel', v),
            ),
            toggle('linearWheel', zh ? '线性滚动' : 'Linear scrolling'),
            slider(
              'linesPerNotch',
              zh ? '每格行数' : 'Lines per notch',
              12,
              profile['linearWheel'],
            ),
            toggle('sideButtons', zh ? '侧键前进后退' : 'Back and forward'),
            toggle('ctrlWheelZoom', zh ? 'Ctrl + 滚轮缩放' : 'Ctrl + wheel zoom'),
            ?extra,
          ],
        ),
      ],
    );
  }
}

/// Show every step while dragging. Commit once on release so a fast drag
/// cannot queue a stream of system changes after the user lets go.
class _Steps extends StatefulWidget {
  const _Steps(this.label, this.value, this.max, this.change);
  final String label;
  final int value, max;
  final ValueChanged<int>? change;
  @override
  State<_Steps> createState() => _StepsState();
}

class _StepsState extends State<_Steps> {
  int? _drag;
  @override
  Widget build(BuildContext context) {
    final value = (_drag ?? widget.value).clamp(1, widget.max);
    final change = widget.change;
    return Padding(
      padding: const EdgeInsets.fromLTRB(9, 3, 9, 2),
      child: Row(
        children: [
          Text(widget.label),
          Expanded(
            child: CupertinoSlider(
              min: 1,
              max: widget.max.toDouble(),
              divisions: widget.max - 1,
              value: value.toDouble(),
              activeColor: context.colors.primary,
              onChanged: change == null
                  ? null
                  : (v) => setState(() => _drag = v.round()),
              onChangeEnd: (v) {
                setState(() => _drag = null);
                if (v.round() != widget.value) change?.call(v.round());
              },
            ),
          ),
          SizedBox(
            width: 27,
            child: Text(
              change == null ? '—' : '$value',
              textAlign: TextAlign.end,
              style: context.title,
            ),
          ),
        ],
      ),
    );
  }
}
