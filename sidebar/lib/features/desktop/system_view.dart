import 'dart:io';

import 'package:material_ui/material_ui.dart';

import '../../app/sidebar_controller.dart';
import '../../ui/panel_disclosure.dart';
import '../../ui/setting_rows.dart';
import '../../ui/panel_row.dart';
import '../../theme/desktop_theme.dart';
import 'controller.dart';

import 'widgets.dart';

class SystemView extends StatefulWidget {
  const SystemView(this.c, {super.key});
  final SidebarController c;
  @override
  State<SystemView> createState() => _SystemState();
}

class _SystemState extends State<SystemView> {
  SidebarController get c => widget.c;
  DesktopController get d => c.desktop;
  bool get zh => c.zh;
  String? version, check;
  bool busy = false, login = false;
  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    final r = await d.call('about');
    if (mounted) {
      setState(() {
        version = r?['version'];
        login = r?['login'] == true;
      });
    }
  }

  Future<void> _update() async {
    setState(() => busy = true);
    final r = await d.call('check');
    if (!mounted) return;
    setState(() {
      busy = false;
      check = r?['target'] == null
          ? (zh ? '检查失败，请核对 CLI 和代理' : 'Check CLI or proxy')
          : r?['available'] == true
          ? '↑ ${r?["target"]}'
          : (zh ? '已是最新版' : 'Up to date');
    });
  }

  Future<void> _login(bool on) async {
    final r = await d.call({'login': on});
    if (mounted && r?['login'] != null) {
      setState(() => login = r?['login'] == true);
    } else if (mounted) {
      c.showToast(
        zh
            ? '无法修改登录启动，请检查安装路径和权限'
            : 'Could not change startup. Check installation and permissions.',
      );
    }
  }

  @override
  Widget build(BuildContext context) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (d.error case final e?) Note(explain(e, zh), warning: true),
        if (!d.owner) DeskButton(zh ? '接管本机服务' : 'Claim this desktop', d.claim),
        if (d.owner && d.connectable) ...[
          if (d.supportsInput)
            PanelRow(
              title: zh ? '鼠标与键盘' : 'Mouse & keyboard',
              onTap: c.openInput,
              trailing: SymbolIcon.next.icon(context, size: 11),
            ),
          SettingToggle(zh ? '登录时启动' : 'Start at login', login, _login),
          Note(
            zh ? '启动后恢复设备连接和已授权的服务。锁屏期间暂停剪贴板、键鼠与唤醒，解锁后恢复。' : 'Restore enabled services on launch. Locking suspends clipboard, input and wake until unlock.',
          ),
          if (d.paused)
            DeskButton(
              zh ? '恢复剪贴板、键鼠与唤醒' : 'Resume clipboard, input and wake',
              () => d.run('resume'),
              primary: true,
            )
          else ...[
            PanelDisclosure(
              title: Text(zh ? '排除应用' : 'Excluded apps'),
              children: [
                Note(
                  zh ? '选区与剪贴板发送会跳过这些前台应用。用逗号分隔，保存后需重新开启同步。' : 'Skip foreground apps for selection and outgoing copies. Separate with commas. Saving pauses sync.',
                ),
                DeskField(
                  Platform.isMacOS
                      ? 'com.apple.Notes, com.apple.mail'
                      : 'notepad.exe, outlook.exe',
                  zh ? '保存' : 'Save',
                  d.exclude,
                  initial: d.excluded.join(', '),
                ),
              ],
            ),
            SettingToggle(
              zh ? '保持唤醒，允许熄屏' : 'Stay awake, allow display sleep',
              d.awake,
              (v) => d.run({'awake': v}),
            ),
          ],
          SettingToggle(
            zh ? '静音文件和剪贴板提示' : 'Mute transfer and clipboard alerts',
            d.muted,
            d.mute,
          ),
          if (Platform.isMacOS) ...[
            Section(zh ? 'macOS 权限' : 'macOS permissions'),
            Note(
              zh ? '按需打开系统设置，将应用卡片拖入列表并打开开关。' : 'Open only the setting you need. Drag the app card into the list and turn it on.',
            ),
            PermissionButton(d),
            PermissionButton(d, screen: true),
          ],
          if (!d.paused)
            DeskButton(
              zh ? '暂停剪贴板、键鼠与唤醒' : 'Pause clipboard, input and wake',
              () => d.run('pause'),
            ),
        ],
        const Divider(),
        Section(
          zh ? '关于' : 'About',
          trailing: DeskButton(
            busy
                ? (zh ? '检查中…' : 'Checking…')
                : (zh ? '检查更新' : 'Check for updates'),
            busy ? null : _update,
          ),
        ),
        Note(
          'Sidebar · ${const String.fromEnvironment("SIDEBAR_VERSION", defaultValue: "0.3.2-dev")}   CLI · ${version ?? "—"}   Gateway · ${c.gateway.snapshot?.gateway.version ?? "—"}',
        ),
        if (check != null) Note(check!),
        Note(
          zh ? '使用 lg 的下载代理与签名校验。更新前请先完成任务并退出所有侧边栏窗口。' : 'Uses the CLI proxy and verification. Finish tasks and quit all Sidebar windows before upgrading.',
        ),
        const SelectableText('lg sidebar update --launch'),
        if (d.owner && d.connectable)
          DeskButton(zh ? '重置本机设备' : 'Reset this device', () async {
            if (await confirm(
              context,
              zh,
              zh ? '重置本机设备' : 'Reset this device',
              zh ? '将停止任务，移除登录启动、配对和设备设置。已收文件和网关不变。' : 'Stop tasks, remove login startup, pairings and input settings. Received files and gateway stay intact.',
            )) {
              if (login) {
                await _login(false);
                if (login) return;
              }
              c.toggleSelection(false);
              await d.run('reset_devices');
            }
          }, danger: true),
      ],
    );
  }
}
