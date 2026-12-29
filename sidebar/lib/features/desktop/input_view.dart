import 'package:cupertino_ui/cupertino_ui.dart'
    show CupertinoSlidingSegmentedControl;
import 'package:material_ui/material_ui.dart';

import '../../theme/desktop_theme.dart';
import '../../ui/panel_disclosure.dart';
import '../../ui/setting_rows.dart';
import 'controller.dart';
import 'input_device.dart';
import 'mouse_controls.dart';
import 'widgets.dart';

class InputView extends StatelessWidget {
  const InputView(this.d, {super.key});
  final DesktopController d;
  bool get zh => d.zh();

  Future<void> _preset(
    BuildContext context,
    String target,
    String style,
  ) async {
    if (target == 'mouse' &&
        rows(d.input?['settings']['mouse']['devices']).isNotEmpty) {
      if (!await confirm(
        context,
        zh,
        zh ? '统一鼠标习惯？' : 'Use one mouse profile?',
        zh
            ? '将清除单独设置的鼠标配置，所有鼠标跟随新预设。'
            : 'This replaces individual mouse profiles with the new defaults.',
      )) {
        return;
      }
    }
    await d.inputPreset(target, style);
  }

  @override
  Widget build(BuildContext context) {
    final input = d.input;
    final devices = input == null
        ? const <InputDevice>[]
        : InputDevice.read(input).toList();
    final settings = input?['settings'];
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (d.error case final e?) Note(explain(e, zh), warning: true),
        if (!d.owner)
          DeskButton(zh ? '接管本机服务' : 'Claim this desktop', d.claim)
        else if (d.paused)
          DeskButton(
            zh ? '恢复剪贴板、键鼠与唤醒' : 'Resume clipboard, input and wake',
            () => d.run('resume'),
          )
        else if (input == null || settings == null) ...[
          if (d.recovery) Note(explain('restore', zh), warning: true),
          DeskButton(
            zh ? '连接键鼠服务' : 'Connect input service',
            () => d.inputAction('start'),
          ),
        ] else ...[
          SettingToggle(
            zh ? '启用键鼠映射' : 'Enable mappings',
            settings['enabled'],
            (enabled) async {
              if (enabled &&
                  !await confirm(
                    context,
                    zh,
                    zh ? '应用键鼠设置？' : 'Apply mappings?',
                    devices
                        .where((e) => e.details['connected'] == true)
                        .map((e) => e.name)
                        .join(' · '),
                  )) {
                return;
              }
              if (context.mounted) d.editInput((s) => s['enabled'] = enabled);
            },
          ),
          if (!d.inputEnabled)
            Note(
              zh
                  ? '可先调整设置，开启映射后生效。'
                  : 'Adjust preferences now. Enable mappings to apply them.',
            ),
          if (input['permission'] != 'granted') ...[
            Note(
              zh
                  ? '点击下方按钮，将应用卡片拖入系统权限列表。'
                  : 'Open Settings and drag the app card into the list.',
            ),
            PermissionButton(d, primary: true),
          ],
          if (input['secure'] == true || input['issues'] > 0)
            Note(
              zh
                  ? '安全输入或驱动问题可能暂停映射。'
                  : 'Secure input or a driver issue may pause mappings.',
              warning: true,
            ),
          for (final kind in ['mouse', 'keyboard']) ...[
            const Divider(),
            SettingToggle(
              kind == 'mouse'
                  ? (zh ? '鼠标' : 'Mouse')
                  : (zh ? '键盘' : 'Keyboard'),
              settings[kind]['enabled'],
              (v) => d.editInput((s) => s[kind]['enabled'] = v),
            ),
            Padding(
              padding: const EdgeInsets.symmetric(horizontal: 9, vertical: 4),
              child: CupertinoSlidingSegmentedControl<String>(
                groupValue: input['${kind}Style'] == 'custom'
                    ? null
                    : input['${kind}Style'],
                children: {
                  'windows': Text(zh ? 'Windows 习惯' : 'Windows'),
                  'mac': Text(zh ? 'macOS 习惯' : 'macOS'),
                },
                onValueChanged: (v) {
                  if (v != null) _preset(context, kind, v);
                },
              ),
            ),
            if (input['${kind}Style'] == 'custom')
              Note(zh ? '当前为自定义设置' : 'Custom settings'),
            if (kind == 'mouse')
              MouseControls(
                settings['mouse']['defaults'],
                zh,
                (key, value) =>
                    d.editInput((s) => s['mouse']['defaults'][key] = value),
                extra: SettingToggle(
                  zh ? '中键拖动滚动' : 'Middle-button scrolling',
                  input['middleDragScroll'],
                  (v) => d.editInput((s) => s['mouse']['middleDragScroll'] = v),
                ),
              )
            else ...[
              if (d.inputEnabled &&
                  settings['keyboard']['enabled'] == true &&
                  input['keyboardStyle'] != 'mac' &&
                  input['permission'] == 'granted' &&
                  input['keyboard'] != 'running')
                Note(
                  zh ? '键盘监听未运行，Alt + Tab 等快捷键暂不可用。请检查辅助功能权限并重新启用键盘。' : 'Keyboard shortcuts such as Alt + Tab are inactive. Check Accessibility and re-enable the keyboard.',
                  warning: true,
                ),
              for (final device in devices.where((e) => e.switchable))
                DeviceControls(d, device, settings[kind]),
              _Shortcuts(d, settings['keyboard']),
            ],
            for (final device in devices.where(
              (e) => e.kind == kind && !e.switchable,
            ))
              DeviceControls(d, device, settings[kind]),
          ],
          const Divider(),
          DeskButton(
            zh ? '停用并还原系统设置' : 'Disable and restore system',
            () => d.inputAction('restore'),
          ),
          DeskButton(
            zh ? '退出键鼠服务' : 'Release input service',
            () => d.inputAction('stop'),
          ),
        ],
      ],
    );
  }
}

class _Shortcuts extends StatelessWidget {
  const _Shortcuts(this.d, this.keyboard);
  final DesktopController d;
  final MapView keyboard;
  @override
  Widget build(BuildContext context) {
    final zh = d.zh();
    final List rules = keyboard['appRules'];
    void exclude(String id, bool add) {
      final bundle = id.trim();
      if (bundle.isEmpty) return;
      d.editInput((s) {
        final List latest = s['keyboard']['appRules'];
        latest.removeWhere((rule) => rule['bundleId'] == bundle);
        if (add) latest.add({'bundleId': bundle, 'class': 'passthrough'});
      });
    }

    return PanelDisclosure(
      title: Text(
        zh ? '快捷键与应用例外' : 'Shortcuts and app exceptions',
        style: context.body,
      ),
      children: [
        SettingToggle(
          zh ? 'Shift 切换输入法' : 'Shift changes input',
          keyboard['shiftSwitchesInput'],
          (v) => d.editInput((s) => s['keyboard']['shiftSwitchesInput'] = v),
        ),
        for (final e in {
          'editing': '编辑',
          'navigation': '导航',
          'windows': '窗口与切换应用 · Alt + Tab',
          'startMenu': '开始菜单',
          'system': '系统与截图',
          'inputSource': '输入法',
          'appFixes': '应用适配',
          'terminal': '终端',
        }.entries)
          SettingToggle(
            zh
                ? e.value
                : e.key == 'windows'
                ? 'Windows & apps · Alt + Tab'
                : e.key,
            keyboard['groups'][e.key],
            (v) => d.editInput((s) => s['keyboard']['groups'][e.key] = v),
          ),
        for (final rule in rows(rules))
          Row(
            children: [
              Expanded(
                child: Text(
                  rule['bundleId'],
                  overflow: TextOverflow.ellipsis,
                  style: context.caption,
                ),
              ),
              DeskButton('×', () => exclude(rule['bundleId'], false)),
            ],
          ),
        DeskField(
          'com.example.app',
          zh ? '排除' : 'Exclude',
          (id) async => exclude(id, true),
        ),
      ],
    );
  }
}
