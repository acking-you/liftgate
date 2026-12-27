import 'dart:convert';

import 'package:material_ui/material_ui.dart';

import '../../app/sidebar_controller.dart';
import '../../theme/desktop_theme.dart';
import '../../ui/panel_button.dart';
import '../../ui/setting_rows.dart';
import 'controller.dart';
import 'widgets.dart';

class FilesView extends StatelessWidget {
  const FilesView(this.c, {super.key});
  final SidebarController c;
  DesktopController get d => c.desktop;
  bool get zh => c.zh;
  @override
  Widget build(BuildContext context) {
    final selected = d.selected;
    final status = d.status;
    final pair = d.pair;
    final peers = d.trusted;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (d.error case final e?)
          PanelButton(
            onTap: d.dismiss,
            child: Note(explain(e, zh), warning: true),
          ),
        if (pair != null && pair['stage'] != 'paired') PairingCard(d, pair),
        Section(
          zh ? '待发送 · ${d.draft.length}' : 'Draft · ${d.draft.length}',
          trailing: Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              if (d.draft.isNotEmpty)
                DeskButton(
                  d.grid ? (zh ? '列表' : 'List') : (zh ? '网格' : 'Grid'),
                  d.toggleGrid,
                ),
              DeskButton(zh ? '+ 文件' : '+ Files', () => d.add()),
              DeskButton(zh ? '+ 文件夹' : '+ Folder', () => d.add(folder: true)),
            ],
          ),
        ),
        if (d.draft.isEmpty)
          Container(
            margin: const EdgeInsets.all(6),
            padding: const EdgeInsets.symmetric(vertical: 26, horizontal: 10),
            decoration: BoxDecoration(
              color: context.colors.surfaceContainer,
              borderRadius: BorderRadius.circular(10),
            ),
            child: Center(
              child: Text(
                zh ? '拖放文件或文件夹到这里' : 'Drop files or folders here',
                style: context.body,
              ),
            ),
          )
        else ...[
          if (d.grid)
            SizedBox(
              height: d.draft.length <= 2
                  ? 88
                  : d.draft.length <= 4
                  ? 176
                  : 246,
              child: GridView.builder(
                primary: false,
                scrollCacheExtent: const ScrollCacheExtent.pixels(24),
                gridDelegate: const SliverGridDelegateWithMaxCrossAxisExtent(
                  maxCrossAxisExtent: 144,
                  mainAxisExtent: 88,
                ),
                itemCount: d.draft.length,
                itemBuilder: (ctx, i) =>
                    _Item(c, d.draft[i], true, key: ValueKey(d.draft[i]['id'])),
              ),
            )
          else
            for (final item in d.draft)
              _Item(c, item, false, key: ValueKey(item['id'])),
          Row(
            children: [
              Expanded(
                child: Note(
                  '${bytes(d.draft.fold<int>(0, (v, i) => v + (i["bytes"] as int? ?? 0)))}${d.draft.any((i) => i["folder"] == true) ? (zh ? " + 文件夹待计算" : " + folders pending") : ""}',
                ),
              ),
              DeskButton(zh ? '清空' : 'Clear', () => d.run('clear')),
            ],
          ),
        ],
        const Divider(),
        if (!d.connectable)
          Note(
            zh
                ? '此系统支持本机草稿和文字提取，暂未开放设备连接。'
                : 'Local drafts and extraction only on this platform.',
          )
        else if (!d.owner)
          DeskButton(zh ? '接管本机设备' : 'Claim devices', () => d.run('claim'))
        else if (status == null) ...[
          Section(zh ? '连接另一台电脑' : 'Connect another computer'),
          Note(
            zh ? '启用本地网络发现。Sidebar 使用独立身份，需重新配对。文件接收和剪贴板默认关闭。' : 'Discover nearby devices. Pair again with this new identity. Incoming files and clipboard are off by default.',
          ),
          Align(
            alignment: Alignment.centerRight,
            child: DeskButton(
              zh ? '启用设备连接' : 'Enable connections',
              () => d.run('enable'),
              primary: true,
            ),
          ),
        ] else ...[
          if (peers.isNotEmpty)
            SettingChoice<String>(zh ? '接收设备' : 'Send to', d.selectedId ?? '', {
              '': zh ? '选择设备' : 'Choose',
              for (final p in peers)
                p['id']: '${p["name"]} · ${shortId(p["id"])}',
            }, (id) => d.choose(id.isEmpty ? null : id)),
          if (selected != null) Note(peerLabel(selected, zh)),
          Row(
            children: [
              DeskButton(
                peers.isEmpty
                    ? (zh ? '配对设备' : 'Pair a device')
                    : (zh ? '管理设备' : 'Manage devices'),
                () => c.showPage(PanelPage.devices),
              ),
              const Spacer(),
              DeskButton(
                zh ? '发送' : 'Send',
                d.draft.isEmpty ||
                        d.preparing ||
                        d.sending ||
                        selected?['online'] != true
                    ? null
                    : d.send,
                primary: true,
              ),
            ],
          ),
          if (d.preparing)
            Row(
              children: [
                Expanded(child: Note(zh ? '正在准备文件清单…' : 'Preparing files…')),
                DeskButton(
                  zh ? '取消' : 'Cancel',
                  () => d.run({'cancel': 'scan'}),
                ),
              ],
            ),
          if (d.transfers.isNotEmpty) ...[
            const Divider(),
            Section(
              zh ? '传输记录' : 'Transfers',
              trailing: DeskButton(
                zh ? '清除已结束' : 'Clear finished',
                () => d.run('clear_history'),
              ),
            ),
            for (final task in d.transfers) _Task(d, task),
          ],
        ],
      ],
    );
  }
}

class _Item extends StatefulWidget {
  const _Item(this.c, this.item, this.grid, {super.key});
  final SidebarController c;
  final MapView item;
  final bool grid;
  @override
  State<_Item> createState() => _ItemState();
}

class _ItemState extends State<_Item> {
  MapView get item => widget.item;
  SidebarController get c => widget.c;
  bool get zh => c.zh;
  late final thumb = c.desktop.call({
    'preview': {'id': item['id'], 'text': false},
  });
  Future<void> _read() async {
    final result = await c.desktop.call({
      'preview': {'id': item['id'], 'text': true},
    });
    if (result?['data'] case final String text) c.importText(text);
  }

  @override
  Widget build(BuildContext context) {
    final icon = item['folder'] == true ? SymbolIcon.folder : SymbolIcon.file;
    final name = Text(
      item['name'],
      style: context.body,
      maxLines: 1,
      overflow: TextOverflow.ellipsis,
    );
    final remove = Command(
      SymbolIcon.close,
      zh ? '移除 ${item["name"]}' : 'Remove ${item["name"]}',
      () => c.desktop.run({'remove': item['id']}),
    );
    final open = item['folder'] == true
        ? null
        : () async {
            if (item['image'] == true) {
              final preview = await thumb;
              if (context.mounted && preview?['data'] != null) {
                await showDialog<void>(
                  context: context,
                  builder: (ctx) => Dialog(
                    child: Image.memory(base64Decode(preview!['data'])),
                  ),
                );
              }
            } else if (await confirm(
              context,
              zh,
              zh ? '提取文字' : 'Extract text',
              zh ? '仅在本机读取 UTF-8 文件，最多 8,000 字。核对内容并提交后才发送到模型。' : 'Read up to 8,000 characters of UTF-8 locally. Only submission sends to the model.',
            )) {
              await _read();
            }
          };
    Widget content(Widget child) {
      if (open != null) return PanelButton(onTap: open, child: child);
      // A folder has no preview action. A disabled button hides its name
      // from the macOS accessibility tree in both list and grid views.
      return Semantics(
        container: true,
        label: zh ? '文件夹' : 'Folder',
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 6),
          child: child,
        ),
      );
    }

    if (!widget.grid) {
      return Row(
        children: [
          Expanded(
            child: content(
              Row(
                spacing: 8,
                children: [
                  icon.icon(context, size: 16),
                  Expanded(child: name),
                  Text(
                    item['bytes'] == null
                        ? (zh ? '待计算' : 'Pending')
                        : bytes(item['bytes']),
                    style: context.caption,
                  ),
                ],
              ),
            ),
          ),
          remove,
        ],
      );
    }
    return Stack(
      children: [
        Positioned.fill(
          child: content(
            Column(
              children: [
                Expanded(
                  child: item['image'] == true
                      ? FutureBuilder(
                          future: thumb,
                          builder: (context, snapshot) =>
                              snapshot.data?['data'] == null
                              ? icon.icon(context, size: 25)
                              : Image.memory(
                                  base64Decode(snapshot.data!['data']),
                                ),
                        )
                      : icon.icon(context, size: 25),
                ),
                name,
              ],
            ),
          ),
        ),
        Positioned(right: 0, top: 0, child: remove),
      ],
    );
  }
}

String? _transferIssue(String? reason, bool zh) => switch (reason) {
  'unreachable' => zh ? '文件连接失败。请在接收端的「设备 → 地址与连接」核对 TCP 端口，检查网络和防火墙。' : 'File connection failed. Check the network and firewall for the TCP port under Devices → Addresses on the receiver.',
  'refused' =>
    zh
        ? '请确认对方已允许这台设备发送文件。'
        : 'Check that the receiver allows files from this device.',
  'notPaired' => zh ? '请重新配对。' : 'Pair the devices again.',
  'lost' => zh ? '连接已断开' : 'Connection lost',
  'stalled' => zh ? '连接超时' : 'Connection timed out',
  'busy' => zh ? '对方正忙' : 'Receiver busy',
  'disk' =>
    zh
        ? '请检查接收端的可用空间和文件夹权限。'
        : 'Check free space and folder access on the receiver.',
  'source' => zh ? '源文件已更改或无法读取。' : 'Source file changed or unreadable.',
  'canceledByPeer' => zh ? '对方已取消' : 'Canceled by peer',
  _ => null,
};

class _Task extends StatelessWidget {
  const _Task(this.d, this.t);
  final DesktopController d;
  final MapView t;
  @override
  Widget build(BuildContext context) {
    final zh = d.zh(), id = t['id'] as String;
    final total = t['totalBytes'] as int, done = t['doneBytes'] as int;
    final phase = zh
        ? ({
                'running': '传输中',
                'connecting': '连接中',
                'done': '已完成',
                'failed': '失败',
                'retrying': '自动恢复中',
                'canceled': '已取消',
              }[t['state']] ??
              '—')
        : t['state'];
    final detail = [
      phase,
      '${bytes(done)} / ${bytes(total)}',
      if (t['bytesPerSecond'] > 0 && !finished(t))
        '${bytes(t["bytesPerSecond"])}/s',
      if (t['state'] == 'retrying')
        (zh
            ? '第 ${t['retry']?['attempt'] ?? 1} 次'
            : 'Attempt ${t['retry']?['attempt'] ?? 1}'),
      if (t['state'] == 'retrying' || t['state'] == 'failed')
        ?_transferIssue(t['failure'] ?? t['retry']?['reason'], zh),
    ].join(' · ');
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 7, vertical: 5),
      child: Column(
        children: [
          Row(
            children: [
              Expanded(
                child: Text(
                  '${t["direction"] == "send" ? "↑" : "↓"} ${t["name"]}  ·  ${t["peerName"]}',
                  style: context.body,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                ),
              ),
              if (!finished(t))
                DeskButton(zh ? '取消' : 'Cancel', () => d.run({'cancel': id}))
              else if (t['state'] == 'done' && t['direction'] == 'receive')
                DeskButton(zh ? '定位' : 'Reveal', () => d.run({'reveal': id}))
              else if (d.canRetry(id))
                DeskButton(
                  zh ? '放回草稿' : 'Restore draft',
                  () => d.run({'retry': id}),
                ),
            ],
          ),
          if (!finished(t))
            LinearProgressIndicator(
              value: total > 0 ? done / total : null,
              minHeight: 3,
            ),
          Align(
            alignment: Alignment.centerLeft,
            child: Text(detail, style: context.caption),
          ),
        ],
      ),
    );
  }
}

String peerLabel(MapView p, bool zh) => [
  p['os'],
  shortId(p['id']),
  p['online'] == true
      ? (p['connection']?['kind'] ?? (zh ? '在线' : 'Online'))
      : (zh ? '离线' : 'Offline'),
].join(' · ');

class PairingCard extends StatelessWidget {
  const PairingCard(this.d, this.p, {super.key});
  final DesktopController d;
  final MapView p;
  @override
  Widget build(BuildContext context) {
    final zh = d.zh();
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Section(zh ? '设备配对 · ${p["peerName"]}' : 'Pair · ${p["peerName"]}'),
        if (p['code'] != null)
          Center(
            child: Text(
              p['code'],
              style: context.title.copyWith(fontSize: 24, letterSpacing: 5),
            ),
          ),
        Note(
          p['stage'] == 'failed'
              ? (zh
                    ? '配对失败 · ${p["failure"]}'
                    : 'Pairing failed · ${p["failure"]}')
              : p['stage'] == 'code'
              ? (zh
                    ? '请升级另一台设备后重新配对。'
                    : 'Upgrade the other device and pair again.')
              : (zh
                    ? '请核对两台设备上的数字。配对后可在设备页开启收件。'
                    : 'Verify the digits on both devices. Enable file reception separately.'),
        ),
        Row(
          mainAxisAlignment: MainAxisAlignment.end,
          children: [
            DeskButton(zh ? '取消' : 'Cancel', () => d.run('decline')),
            if (p['needsAccept'] == true)
              DeskButton(
                zh ? '一致，接受' : 'Match and accept',
                () => d.run({'accept': p['serial']}),
                primary: true,
              ),
          ],
        ),
        const Divider(),
      ],
    );
  }
}
