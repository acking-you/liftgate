import 'package:material_ui/material_ui.dart';

import '../../theme/desktop_theme.dart';
import '../../ui/panel_button.dart';
import 'controller.dart';

class PermissionButton extends StatelessWidget {
  const PermissionButton(
    this.zh, {
    super.key,
    this.screen = false,
    this.primary = false,
  });
  final bool zh, screen, primary;

  @override
  Widget build(BuildContext context) => DeskButton(
    screen
        ? (zh ? '屏幕录制 · 截图识别' : 'Screen recording for OCR')
        : (zh ? '辅助功能 · 键鼠与划词' : 'Accessibility for input and selection'),
    () => DesktopController.platform.invokeMethod<bool>(
      screen ? 'screenRecording' : 'accessibility',
      zh,
    ),
    primary: primary,
  );
}

class DeskButton extends StatelessWidget {
  const DeskButton(
    this.label,
    this.onTap, {
    super.key,
    this.primary = false,
    this.danger = false,
  });
  final String label;
  final VoidCallback? onTap;
  final bool primary, danger;
  @override
  Widget build(BuildContext context) => PanelButton(
    onTap: onTap,
    emphasized: primary && onTap != null,
    child: Text(
      label,
      style: context.body.copyWith(
        fontWeight: primary ? FontWeight.w600 : null,
        color: onTap == null
            ? context.colors.onSurfaceVariant
            : danger
            ? context.colors.error
            : primary
            ? context.colors.primary
            : null,
      ),
    ),
  );
}

class Note extends StatelessWidget {
  const Note(this.text, {super.key, this.warning = false});
  final String text;
  final bool warning;
  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 5),
    child: Text(
      text,
      style: context.caption.copyWith(
        height: 1.4,
        color: warning ? context.warning : null,
      ),
    ),
  );
}

class Section extends StatelessWidget {
  const Section(this.label, {super.key, this.trailing});
  final String label;
  final Widget? trailing;
  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.fromLTRB(8, 8, 2, 4),
    child: Row(
      children: [
        Expanded(child: Text(label, style: context.title)),
        ?trailing,
      ],
    ),
  );
}

Future<bool> confirm(
  BuildContext context,
  bool zh,
  String title,
  String detail,
) async =>
    await showDialog<bool>(
      context: context,
      builder: (ctx) => AlertDialog(
        insetPadding: const EdgeInsets.all(16),
        scrollable: true,
        title: Text(title, style: ctx.title),
        content: Text(detail, style: ctx.body),
        actions: [
          DeskButton(zh ? '取消' : 'Cancel', () => Navigator.pop(ctx, false)),
          DeskButton(
            zh ? '确认' : 'Confirm',
            () => Navigator.pop(ctx, true),
            primary: true,
          ),
        ],
      ),
    ) ??
    false;

String explain(String code, bool zh) => switch (code) {
  'owner' =>
    zh
        ? '另一浮条管理设备。退出它后可在这里接管。'
        : 'Another Sidebar owns devices. Quit it before claiming here.',
  'occupied' =>
    zh ? '独立版 Isthmus 正在运行，请先退出。' : 'Quit standalone Isthmus first.',
  'source' => zh ? '无法读取，请选择已下载的本地文件。' : 'Choose a readable local file.',
  'overlap' =>
    zh ? '已跳过重复项或包含关系重叠的文件。' : 'Skipped duplicate or overlapping files.',
  'changed' => zh ? '文件已变化，请重新添加确认。' : 'File changed. Remove and add it again.',
  'size' => zh ? '内容过大，或目录层级过深。' : 'Too large or too many nested items.',
  'network' =>
    zh
        ? '操作未完成。请检查连接、配对和目录权限。'
        : 'Check connection, pairing and folder permissions.',
  'offline' => zh ? '设备离线，请等它重新连接。' : 'Wait for this device to reconnect.',
  'busy' => zh ? '请等待当前准备完成。' : 'Another batch is being prepared.',
  'cancelled' => zh ? '已取消，文件已放回草稿。' : 'Cancelled. Files returned to draft.',
  'stale' => zh ? '状态已变化，请重新确认。' : 'State changed. Confirm again.',
  'clipboard' => zh ? '请检查剪贴板权限。' : 'Check clipboard permissions.',
  'restore' =>
    zh
        ? '请检查辅助功能权限并重试还原。'
        : 'Check Accessibility permission and retry recovery.',
  'pause_write' => zh ? '已暂停，但未能保存。重启后可能恢复，请重试。' : 'Paused for now. Could not save the pause for the next launch. Retry.',
  'write' =>
    zh ? '无法写入或同名文件已存在。' : 'Cannot write or destination already exists.',
  _ => zh ? '当前平台或组件不支持，请检查版本。' : 'Unavailable. Check component versions.',
};

class DeskField extends StatefulWidget {
  const DeskField(
    this.hint,
    this.action,
    this.submit, {
    super.key,
    this.initial,
  });
  final String hint, action;
  final String? initial;
  final ValueChanged<String> submit;
  @override
  State<DeskField> createState() => _DeskFieldState();
}

class _DeskFieldState extends State<DeskField> {
  late final _text = TextEditingController(text: widget.initial);
  @override
  void dispose() {
    _text.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.symmetric(horizontal: 8),
    child: Row(
      spacing: 8,
      children: [
        Expanded(
          child: TextField(
            controller: _text,
            decoration: InputDecoration(hintText: widget.hint, isDense: true),
            style: context.body,
            onSubmitted: widget.submit,
          ),
        ),
        DeskButton(
          widget.action,
          () => widget.submit(_text.text.trim()),
          primary: true,
        ),
      ],
    ),
  );
}
