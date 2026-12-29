import 'dart:async';

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../../theme/desktop_theme.dart';
import '../../ui/panel_disclosure.dart';
import '../../ui/setting_rows.dart';
import 'controller.dart';
import 'mouse_controls.dart';
import 'widgets.dart';

/// DeviceEntry flattens the HID device and its current status into one row.
/// A disconnected device can still have a profile the user wants to edit.
class InputDevice {
  const InputDevice(this.id, this.kind, this.name, this.details);

  final String id, kind, name;
  final MapView details;

  static Iterable<InputDevice> read(MapView input) sync* {
    for (final entry in input['devices'] as List? ?? const []) {
      if (entry
          case {
            'id': final String id,
            'kind': final String kind,
            'name': final String name,
          }
          when id.isNotEmpty && (kind == 'keyboard' || kind == 'mouse')) {
        yield InputDevice(id, kind, name, entry.cast<String, dynamic>());
      }
    }
  }

  bool get switchable => kind == 'keyboard' && details['hasModeSwitch'] == true;

  MapView? record(MapView group) =>
      rows(group['devices']).where((r) => r['id'] == id).firstOrNull;

  MapView defaults(MapView group) => {
    'id': id,
    'name': name,
    if (kind == 'keyboard') ...{
      'layout': 'auto',
      'style': group['defaultStyle'],
      'functionKeys': group['defaultStyle'] == 'windows'
          ? 'standard'
          : 'system',
    } else
      'profile': MapView.of(group['defaults']),
  };
}

class DeviceControls extends StatelessWidget {
  DeviceControls(this.d, this.device, this.group)
    : super(key: ValueKey((device.kind, device.id)));

  final DesktopController d;
  final InputDevice device;
  final MapView group;
  bool get zh => d.zh();

  void _edit(String key, Object value) {
    d.editInput((s) {
      final MapView latest = s[device.kind];
      final existing = device.record(latest);
      final entry = existing ?? device.defaults(latest);
      if (existing == null) (latest['devices'] as List).add(entry);
      final MapView profile = entry['profile'] ?? entry;
      profile[key] = value;
    });
  }

  Future<void> _identify(BuildContext context) async {
    await d.inputAction('probe', device.id);
    try {
      if (!context.mounted || d.error != null) return;
      final layout = await showDialog<String>(
        context: context,
        builder: (_) => _Identify(zh),
      );
      if (layout != null && context.mounted) _edit('layout', layout);
    } finally {
      await d.inputAction('end_probe');
    }
  }

  @override
  Widget build(BuildContext context) {
    final existing = device.record(group);
    final keyboard = device.kind == 'keyboard';
    final entry = existing ?? device.defaults(group);
    final meta = device.details;
    final connected = meta['connected'] == true;
    final automatic = entry['layout'] == 'auto';
    final layout = meta['layout'] == 'mac' ? 'Mac' : 'PC';
    final confirmMode = device.switchable && connected && automatic;
    Widget choice(String key, String label, Map<String, String> options) =>
        SettingChoice<String>(label, entry[key], options, (v) => _edit(key, v));
    return PanelDisclosure(
      initiallyExpanded: confirmMode,
      title: Text(
        device.name,
        style: context.body,
        maxLines: 1,
        overflow: TextOverflow.ellipsis,
      ),
      subtitle: Text(
        [
          if (!connected)
            zh ? '未连接' : 'Offline'
          else if (meta['applied'] == true)
            zh ? '已应用' : 'Applied'
          else if (meta['transport'] case final String type
              when type.isNotEmpty)
            type,
          if (meta['viaKvm'] == true) 'KVM',
          if (keyboard)
            automatic ? (zh ? '自动识别为 $layout' : 'Auto: $layout') : layout,
          if (confirmMode) zh ? '请确认拨杆' : 'Check mode',
          if (existing != null)
            zh ? '独立设置' : 'Override'
          else
            zh ? '跟随默认' : 'Default',
        ].join(' · '),
        style: context.caption,
      ),
      children: [
        if (keyboard) ...[
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: 9, vertical: 5),
            child: Row(
              children: [
                Expanded(
                  child: Text(
                    device.switchable
                        ? (zh ? '键盘拨杆' : 'Keyboard mode')
                        : (zh ? '物理布局' : 'Physical layout'),
                  ),
                ),
                PanelSegments<String>(entry['layout'], {
                  'auto': zh ? '自动' : 'Auto',
                  'pc': device.switchable ? 'Windows' : 'PC',
                  'mac': 'Mac',
                }, (v) => _edit('layout', v)),
              ],
            ),
          ),
          if (meta['viaKvm'] == true)
            Note(
              zh ? 'KVM 可能隐藏真实布局，请按实际键盘选择。' : 'A KVM may hide the layout. Choose the attached keyboard’s layout.',
            )
          else if (device.switchable)
            Note(
              zh ? '系统无法读取键盘拨杆。请按实际模式选择，选错会影响 Alt + Tab 等快捷键。' : 'Match the keyboard’s physical mode for Alt + Tab and other shortcuts. The system cannot read the switch.',
              warning: confirmMode,
            ),
          choice('style', zh ? '键盘习惯' : 'Key mapping', const {
            'mac': 'macOS',
            'windows': 'Windows',
          }),
          choice('functionKeys', zh ? '功能键' : 'Function keys', {
            'system': zh ? '跟随系统' : 'System',
            'standard': 'F1–F12',
          }),
          if (connected)
            DeskButton(
              zh ? '识别键盘布局' : 'Identify layout',
              () => _identify(context),
            ),
        ] else ...[
          SettingToggle(zh ? '跟随默认鼠标设置' : 'Use defaults', existing == null, (
            useDefaults,
          ) {
            d.editInput((s) {
              final MapView mouse = s['mouse'];
              final List records = mouse['devices'];
              if (useDefaults) {
                records.removeWhere((r) => r['id'] == device.id);
              } else if (device.record(mouse) == null) {
                records.add(device.defaults(mouse));
              }
            });
          }),
          if (existing != null) MouseControls(existing['profile'], zh, _edit),
        ],
      ],
    );
  }
}

class _Identify extends StatefulWidget {
  const _Identify(this.zh);
  final bool zh;
  @override
  State<_Identify> createState() => _IdentifyState();
}

class _IdentifyState extends State<_Identify> {
  Timer? timer;
  @override
  void initState() {
    super.initState();
    timer = Timer(const Duration(seconds: 20), () {
      if (ModalRoute.of(context)?.isCurrent == true) Navigator.pop(context);
    });
  }

  @override
  void dispose() {
    timer?.cancel();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => Focus(
    autofocus: true,
    onKeyEvent: (node, event) {
      if (event is! KeyDownEvent) return KeyEventResult.ignored;
      final layout = switch (event.physicalKey) {
        PhysicalKeyboardKey.metaLeft || PhysicalKeyboardKey.metaRight => 'mac',
        PhysicalKeyboardKey.altLeft || PhysicalKeyboardKey.altRight => 'pc',
        _ => null,
      };
      if (layout == null || ModalRoute.of(context)?.isCurrent != true) {
        return KeyEventResult.ignored;
      }
      Navigator.pop(context, layout);
      return KeyEventResult.handled;
    },
    child: AlertDialog(
      insetPadding: const EdgeInsets.all(16),
      content: Text(
        widget.zh ? '按一下紧挨空格键的 ⌘ 或 Alt 键。映射已暂时关闭，20 秒后恢复。' : 'Press ⌘ or Alt next to Space. Mapping resumes within 20 seconds.',
      ),
      actions: [
        DeskButton(widget.zh ? '取消' : 'Cancel', () => Navigator.pop(context)),
      ],
    ),
  );
}
