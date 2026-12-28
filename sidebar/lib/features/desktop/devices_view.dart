import 'package:material_ui/material_ui.dart';

import '../../theme/desktop_theme.dart';
import '../../ui/setting_rows.dart';
import 'controller.dart';
import 'files_view.dart';
import 'widgets.dart';

class DevicesView extends StatelessWidget {
  const DevicesView(this.d, {super.key});
  final DesktopController d;
  @override
  Widget build(BuildContext context) {
    final zh = d.zh(), s = d.status;
    if (s == null) {
      return Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Section(zh ? '剪贴板同步' : 'Clipboard sharing'),
          Note(
            zh ? '配对后，可为每台设备选择只发送、只接收或双向同步新复制的纯文本。' : 'Pair a device to send, receive or sync new plain text in both directions.',
          ),
          Section(zh ? '局域网与文件传输' : 'Local network & files'),
          Note(
            zh ? '两端启用后会自动发现附近设备，也可以输入地址。配对后仍需单独允许收件和剪贴板同步。' : 'Enable connections on both computers to discover nearby devices or pair by address. Allow files and clipboard separately after pairing.',
          ),
          Note(
            zh
                ? '正在使用独立版 Isthmus？请先退出，再在这里重新配对。'
                : 'Using standalone Isthmus? Quit it first, then pair here.',
          ),
          if (d.error case final e?) Note(explain(e, zh), warning: true),
          if (!d.owner)
            DeskButton(
              zh ? '接管本机服务' : 'Claim this desktop',
              () => d.run('claim'),
            )
          else
            DeskButton(
              zh ? '启用设备连接' : 'Enable connections',
              () => d.run('enable'),
              primary: true,
            ),
        ],
      );
    }
    final me = s['me'];
    final sharing = (d.link!['sharing'] as List).cast<List>();
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (d.error case final e?) Note(explain(e, zh), warning: true),
        if (d.pair case final p?)
          if (p['stage'] != 'paired') PairingCard(d, p),
        if (d.peers.isEmpty)
          Note(zh ? '正在查找附近设备…' : 'Looking for nearby devices…'),
        if (d.trusted.isEmpty)
          Note(
            zh ? '剪贴板同步未开启。请先配对，再选择同步方向。' : 'Clipboard sharing is off. Pair a device, then choose a direction.',
          ),
        Section(zh ? '设备与权限' : 'Devices & permissions'),
        Note(
          zh ? '配对后按设备开启收件或剪贴板，仅本次服务有效。请勿复制敏感资料，无法识别所有密码。' : 'Allow files and text separately for this run. Some secrets cannot be detected.',
        ),
        for (final p in [
          ...d.trusted,
          ...d.peers.where((p) => p['paired'] != true),
        ]) ...[
          Row(
            children: [
              Expanded(
                child: Padding(
                  padding: const EdgeInsets.all(8),
                  child: Text(
                    p['name'],
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: context.title,
                  ),
                ),
              ),
              if (p['paired'] == true)
                DeskButton(zh ? '解除配对' : 'Unpair', () async {
                  if (await confirm(
                    context,
                    zh,
                    zh ? '解除配对' : 'Unpair',
                    zh ? '会停止与这台设备的传输和剪贴板同步。' : 'Stop transfers and clipboard sharing with this peer?',
                  )) {
                    await d.run({'forget': p['id']});
                  }
                }, danger: true)
              else
                DeskButton(
                  zh ? '配对' : 'Pair',
                  () => d.run({'pair': p['id']}),
                  primary: true,
                ),
            ],
          ),
          Note(peerLabel(p, zh)),
          if (p['paired'] == true) ...[
            _direction(
              context,
              p,
              sharing.where((v) => v[0] == p['id']).firstOrNull,
            ),
            SettingToggle(
              zh ? '自动收取文件' : 'Receive files automatically',
              d.link?['inbox']?.contains(p['id']) == true,
              (on) async {
                if (on &&
                    !await confirm(
                      context,
                      zh,
                      zh ? '允许自动收件' : 'Allow incoming files',
                      zh
                          ? '允许 ${p["name"]} 将文件保存到 ${s["receiveDir"]}。关闭时会停止正在接收的任务。'
                          : 'Allow ${p["name"]} to save files to ${s["receiveDir"]}. Turning this off stops incoming transfers.',
                    )) {
                  return;
                }
                await d.run({
                  'inbox': {'peer': p['id'], 'allow': on},
                });
              },
            ),
          ],
          const Divider(),
        ],
        if (sharing.isNotEmpty) ...[
          if (d.link?['access'] == 'ask') ...[
            Note(
              zh ? '发送已暂停。请在系统设置中允许 Sidebar 始终从其他 App 粘贴，之后新复制的文字才会同步。' : 'Sending paused. In System Settings, allow Sidebar to always paste from other apps. Only new copies will sync.',
            ),
            DeskButton(
              zh ? '允许读取剪贴板' : 'Request clipboard access',
              () => d.run('clipboard_access'),
            ),
          ],
          if (d.link?['access'] == 'denied')
            Note(
              zh
                  ? '发送已暂停，请检查系统的粘贴权限。'
                  : 'Sending paused. Check system paste permissions.',
              warning: true,
            ),
          if (d.link?['writeError'] == true)
            Note(
              zh
                  ? '无法写入剪贴板，请重试。'
                  : 'Could not write to the clipboard. Try again.',
              warning: true,
            ),
          DeskButton(
            zh ? '暂停全部同步' : 'Pause all clipboard sharing',
            () => d.run('pause_sharing'),
          ),
        ],
        DeskField(
          zh ? '本机名称' : 'Device name',
          zh ? '改名' : 'Rename',
          (s) => d.run({'rename': s}),
          initial: me['name'],
        ),
        ExpansionTile(
          title: Text(zh ? '地址与连接' : 'Addresses', style: context.body),
          children: [
            Note('ID · ${me["id"]}   TCP · ${me["port"]}'),
            for (final path in rows(me['paths']))
              SelectableText(
                '${path["interface"]} · ${path["address"]}:${me["port"]}',
              ),
          ],
        ),
        Section(zh ? '手动配对' : 'Manual pairing'),
        DeskField(
          '192.168.1.2:47821',
          zh ? '按地址配对' : 'Pair by address',
          (s) => d.run({'address': s}),
        ),
        Section(zh ? '接收位置' : 'Receive into'),
        Note(s['receiveDir']),
        Wrap(
          children: [
            DeskButton(zh ? '选择文件夹' : 'Choose folder', d.receiveInto),
            DeskButton(zh ? '定位' : 'Reveal', () => d.run({'reveal': null})),
            if (s['receiveDirChosen'] == true)
              DeskButton(
                zh ? '恢复默认' : 'Use Downloads',
                () => d.run({'folder': null}),
              ),
          ],
        ),
        DeskButton(zh ? '关闭设备连接' : 'Stop connections', () async {
          if (await confirm(
            context,
            zh,
            zh ? '关闭连接' : 'Stop connections',
            zh ? '正在进行的传输将停止。配对关系和已收文件会保留。' : 'Active transfers will stop. Keep pairings and received files.',
          )) {
            await d.run('disable');
          }
        }, danger: true),
      ],
    );
  }

  Widget _direction(BuildContext context, MapView p, List? grant) {
    final zh = d.zh();
    final mode = grant == null ? 0 : (grant[1] ? 1 : 0) + (grant[2] ? 2 : 0);
    return SettingChoice<int>(
      zh ? '剪贴板同步' : 'Clipboard sharing',
      mode,
      {
        0: zh ? '关闭' : 'Off',
        1: zh ? '只发' : 'Send',
        2: zh ? '只收' : 'Receive',
        3: zh ? '双向' : 'Both',
      },
      (next) async {
        if (next == mode) return;
        if (next != 0 &&
            !await confirm(
              context,
              zh,
              zh ? '授权剪贴板' : 'Allow clipboard',
              zh
                  ? '仅授权 ${p["name"]}。发送会读取新复制的文字，接收会替换本机剪贴板。请先暂停其他同步工具，避免重复覆盖或转发敏感内容。'
                  : 'Only for ${p["name"]}. Sending reads new copies. Receiving replaces your clipboard. Pause other sync tools to avoid overwrites or forwarding sensitive text.',
            )) {
          return;
        }
        await d.run({
          'sharing': {
            'peer': p['id'],
            'send': next.isOdd,
            'receive': next >= 2,
            'excluded': d.excluded,
          },
        });
      },
    );
  }
}
