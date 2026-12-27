import 'dart:convert';

import 'package:material_ui/material_ui.dart';

import '../../theme/desktop_theme.dart';
import '../../ui/setting_rows.dart';
import 'controller.dart';
import 'widgets.dart';

class InputView extends StatelessWidget {
  const InputView(this.d, {super.key});
  final DesktopController d;
  bool get zh => d.zh();
  void action(String type, [String? id]) => d.run({
    'input': {'action': type, 'id': id},
  });
  @override
  Widget build(BuildContext context) {
    final input = d.input;
    if (input == null) {
      return Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          DeskButton(
            zh ? '配置键盘和鼠标' : 'Configure keyboard and mouse',
            () => action('start'),
          ),
          if (d.recovery) Note(explain('restore', zh), warning: true),
        ],
      );
    }
    final s = jsonDecode(jsonEncode(input['settings'])) as MapView;
    final keyboard = s['keyboard'], mouse = s['mouse'];
    void save() => d.run({'apply': s});
    Widget toggle(String label, MapView map, String key) =>
        SettingToggle(label, map[key] == true, (v) {
          map[key] = v;
          save();
        });
    final devices = rows(input['devices'])
        .where(
          (item) =>
              item['connected'] == true &&
              ['keyboard', 'mouse'].contains(item['device']['kind']),
        )
        .toList();
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Section(
          zh ? '键盘与鼠标' : 'Keyboard and mouse',
          trailing: DeskButton(zh ? '退出接管' : 'Release', () => action('stop')),
        ),
        Note(
          '${zh ? "辅助功能" : "Accessibility"} · ${input["permission"]}   ⌨ ${input["keyboard"]}   ${zh ? "鼠标" : "Mouse"} · ${input["mouse"]}',
        ),
        if (input['permission'] != 'granted')
          Wrap(
            children: [
              DeskButton(
                zh ? '请求权限' : 'Request permission',
                () => action('permission'),
              ),
              DeskButton(
                zh ? '系统设置' : 'Open Settings',
                () => action('settings'),
              ),
            ],
          ),
        if (input['secure'] == true || input['issues'] > 0)
          Note(
            zh
                ? '安全输入或驱动问题可能暂停映射。'
                : 'Secure input or a driver issue may pause mappings.',
            warning: true,
          ),
        SettingToggle(zh ? '启用设备设置' : 'Enable mappings', s['enabled'], (
          enabled,
        ) async {
          if (enabled &&
              !await confirm(
                context,
                zh,
                zh ? '应用设置' : 'Apply settings',
                devices.map((i) => i['device']['name']).join(' · '),
              )) {
            return;
          }
          s['enabled'] = enabled;
          save();
        }),
        toggle(zh ? '键盘' : 'Keyboard', keyboard, 'enabled'),
        toggle(zh ? '鼠标' : 'Mouse', mouse, 'enabled'),
        for (final item in devices) _device(item, s, save),
        ExpansionTile(
          title: Text(
            zh ? '快捷键与应用例外' : 'Shortcuts and app exceptions',
            style: context.body,
          ),
          children: [
            toggle(
              zh ? 'Shift 切换输入法' : 'Shift changes input',
              keyboard,
              'shiftSwitchesInput',
            ),
            for (final e in {
              'editing': '编辑',
              'navigation': '导航',
              'windows': '窗口与切换应用',
              'startMenu': '开始菜单',
              'system': '系统与截图',
              'inputSource': '输入法',
              'appFixes': '应用适配',
              'terminal': '终端',
            }.entries)
              toggle(zh ? e.value : e.key, keyboard['groups'], e.key),
            _Exceptions(keyboard, save, zh),
          ],
        ),
        DeskButton(
          zh ? '停用并还原系统设置' : 'Disable and restore system',
          () => action('restore'),
        ),
      ],
    );
  }

  Widget _device(MapView entry, MapView settings, VoidCallback save) {
    final MapView device = entry['device'];
    final keyboard = device['kind'] == 'keyboard';
    final MapView group = settings[device['kind']];
    final List records = group['devices'];
    final record = rows(records)
        .where((r) => r['id'] == device['id'])
        .firstOrNull;
    final next =
        record ??
        <String, dynamic>{
          'id': device['id'],
          'name': device['name'],
          if (keyboard) ...{
            'layout': 'auto',
            'style': group['defaultStyle'],
            'functionKeys': 'system',
          } else
            'profile': MapView.of(group['defaults']),
        };
    void apply() {
      if (record == null) records.add(next);
      save();
    }

    final MapView map = keyboard ? next : next['profile'];
    Widget choice(String key, String label, Map<String, String> options) =>
        SettingChoice<String>(label, map[key] ?? options.keys.first, options, (
          v,
        ) {
          map[key] = v;
          apply();
        });
    Widget toggle(String key, String label) =>
        SettingToggle(label, map[key] == true, (v) {
          map[key] = v;
          apply();
        });
    Widget range(String key, String label, int max) => SettingChoice<int>(
      label,
      map[key] ?? 1,
      {for (int i = 1; i <= max; i++) i: '$i'},
      (v) {
        map[key] = v;
        apply();
      },
    );
    return ExpansionTile(
      key: ValueKey(device['id']),
      title: Text(device['name'], maxLines: 1, overflow: TextOverflow.ellipsis),
      subtitle: Text(
        '${device["transport"]} · ${device["viaKvm"] == true ? "KVM · " : ""}${entry["applied"] == true ? (zh ? "已生效" : "Applied") : (zh ? "未生效" : "Inactive")}',
      ),
      children: [
        if (keyboard) ...[
          choice('style', zh ? '修饰键与预设' : 'Modifiers', {
            'mac': 'Mac',
            'windows': 'Windows',
          }),
          choice(
            'layout',
            zh ? '布局 · ${entry["layout"]}' : 'Layout · ${entry["layout"]}',
            {'auto': zh ? '自动' : 'Auto', 'mac': 'Mac', 'pc': 'PC'},
          ),
          choice('functionKeys', zh ? '功能键' : 'Function keys', {
            'system': zh ? '媒体' : 'Media',
            'standard': 'F1–F12',
          }),
          Note(
            zh ? '校准时暂时关闭映射。根据空格旁按键选择布局，20 秒后自动结束。' : 'Pause mapping to check the keys beside Space. Choose a layout within 20 seconds.',
          ),
          Wrap(
            children: [
              DeskButton(
                zh ? '开始校准' : 'Calibrate',
                () => action('probe', device['id']),
              ),
              DeskButton(zh ? '结束' : 'End', () => action('end_probe')),
            ],
          ),
        ] else ...[
          choice('pointer', zh ? '加速' : 'Acceleration', {
            'system': zh ? '系统' : 'System',
            'windows': 'Windows',
          }),
          range('pointerSpeed', zh ? '指针速度' : 'Speed', 20),
          range('linesPerNotch', zh ? '滚轮步长' : 'Lines per notch', 12),
          toggle('reverseWheel', zh ? '反转滚动' : 'Reverse scroll'),
          toggle('linearWheel', zh ? '线性滚动' : 'Linear scroll'),
          toggle('sideButtons', zh ? '侧键前进后退' : 'Back and forward'),
          toggle('ctrlWheelZoom', zh ? 'Ctrl + 滚轮缩放' : 'Ctrl + wheel zoom'),
        ],
      ],
    );
  }
}

class _Exceptions extends StatefulWidget {
  const _Exceptions(this.keyboard, this.save, this.zh);
  final MapView keyboard;
  final VoidCallback save;
  final bool zh;
  @override
  State<_Exceptions> createState() => _ExceptionsState();
}

class _ExceptionsState extends State<_Exceptions> {
  final field = TextEditingController();
  @override
  void dispose() {
    field.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final List rules = widget.keyboard['appRules'];
    return Column(
      children: [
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
              DeskButton('×', () {
                rules.remove(rule);
                widget.save();
              }),
            ],
          ),
        Row(
          children: [
            Expanded(
              child: TextField(
                controller: field,
                decoration: const InputDecoration(hintText: 'com.example.app'),
              ),
            ),
            DeskButton(widget.zh ? '排除' : 'Exclude', () {
              final id = field.text.trim();
              if (id.isEmpty) return;
              rules.removeWhere((r) => r['bundleId'] == id);
              rules.add({'bundleId': id, 'class': 'passthrough'});
              field.clear();
              widget.save();
            }),
          ],
        ),
      ],
    );
  }
}
