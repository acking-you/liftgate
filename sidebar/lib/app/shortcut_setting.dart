import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../features/desktop/widgets.dart';
import '../platform/translation_shortcut.dart';
import '../theme/desktop_theme.dart';
import '../ui/panel_row.dart';
import '../ui/setting_rows.dart';
import 'sidebar_controller.dart';

class ShortcutSetting extends StatelessWidget {
  const ShortcutSetting(this.c, {super.key});
  final SidebarController c;

  Future<void> _record(BuildContext context) async {
    c.recordingShortcut = true;
    try {
      final next = await showDialog<String>(
        context: context,
        builder: (ctx) => AlertDialog(
          insetPadding: const EdgeInsets.all(14),
          title: Text(
            c.zh ? '按下新的翻译快捷键' : 'Press a new shortcut',
            style: ctx.title,
          ),
          content: Focus(
            autofocus: true,
            onKeyEvent: (_, event) {
              if (event is KeyDownEvent) {
                final value = TranslationShortcut.record(event);
                if (value != null) Navigator.pop(ctx, value);
              }
              return KeyEventResult.handled;
            },
            child: Text(
              c.zh ? '按住 Ctrl、Alt 或系统键，搭配字母、数字、反引号或 F1–F12。可同时按 Shift。' : 'Hold Ctrl, Alt or the system key and press a letter, digit, backtick or F1–F12. Shift is optional.',
              style: ctx.body,
            ),
          ),
          actions: [
            DeskButton(c.zh ? '取消' : 'Cancel', () => Navigator.pop(ctx)),
            DeskButton(c.zh ? '停用' : 'Disable', () => Navigator.pop(ctx, '')),
            DeskButton(
              c.zh ? '恢复默认' : 'Default',
              () => Navigator.pop(ctx, TranslationShortcut.standard),
            ),
          ],
        ),
      );
      if (context.mounted && next != null) c.bindShortcut(next);
    } finally {
      c.recordingShortcut = false;
    }
  }

  @override
  Widget build(BuildContext context) {
    final zh = c.zh, key = c.shortcut;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        PanelRow(
          title: zh ? '翻译快捷键' : 'Translation shortcut',
          onTap: () => _record(context),
          trailing: Row(
            spacing: 8,
            children: [
              Text(
                key.enabled ? key.label : (zh ? '已停用' : 'Off'),
                style: context.body.copyWith(color: context.colors.primary),
              ),
              SymbolIcon.next.icon(context, size: 11),
            ],
          ),
        ),
        if (key.enabled && !key.active)
          Row(
            children: [
              Expanded(
                child: Note(
                  zh ? '快捷键被占用。请退出占用它的应用，或更换组合。' : 'Unavailable. Quit the other app or change the shortcut.',
                  warning: true,
                ),
              ),
              DeskButton(
                zh ? '重试' : 'Retry',
                () => c.bindShortcut(key.accelerator),
              ),
            ],
          ),
        if (key.enabled)
          SettingToggle(
            zh ? '按快捷键时填入选中文字' : 'Fill from selection on shortcut',
            c.selectionEnabled,
            c.toggleSelection,
          ),
        if (key.enabled && c.selectionEnabled)
          SettingToggle(
            zh
                ? '将选中文字直接发送到当前翻译模型'
                : 'Send selection directly to the translation model',
            c.autoTranslate,
            c.toggleAutoTranslate,
          ),
      ],
    );
  }
}
