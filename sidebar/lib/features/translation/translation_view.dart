import 'dart:async';

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../../theme/desktop_theme.dart';
import '../../ui/panel_button.dart';
import 'translation_controller.dart';
import 'translation_output.dart';

const _languages = {
  'chinese': '简体中文',
  'english': 'English',
  'japanese': '日本語',
  'korean': '한국어',
  'french': 'Français',
  'german': 'Deutsch',
  'spanish': 'Español',
};

class TranslationView extends StatefulWidget {
  const TranslationView({
    super.key,
    required this.controller,
    required this.zh,
  });
  final TranslationController controller;
  final bool zh;

  @override
  State<TranslationView> createState() => _TranslationViewState();
}

class _TranslationViewState extends State<TranslationView> {
  TranslationController get c => widget.controller;
  bool get zh => widget.zh;
  bool copied = false;
  Timer? _feedback;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) c.focus.requestFocus();
    });
  }

  @override
  void dispose() {
    _feedback?.cancel();
    super.dispose();
  }

  KeyEventResult _handleKey(FocusNode node, KeyEvent event) {
    if (event.logicalKey != LogicalKeyboardKey.enter &&
        event.logicalKey != LogicalKeyboardKey.numpadEnter) {
      return KeyEventResult.ignored;
    }
    if (c.composing || HardwareKeyboard.instance.isShiftPressed) {
      return KeyEventResult.ignored;
    }
    if (event is KeyDownEvent) c.submit();
    return KeyEventResult.handled;
  }

  Future<void> copy() async {
    await Clipboard.setData(ClipboardData(text: c.result));
    if (!mounted) return;
    setState(() => copied = true);
    _feedback?.cancel();
    _feedback = Timer(const Duration(seconds: 1), () {
      if (mounted) setState(() => copied = false);
    });
  }

  String? get _notice {
    final error = c.failure ?? c.catalogError;
    if (error != null) {
      return switch (error) {
        'unsupported' =>
          zh ? '网关不支持翻译，请升级 Liftgate' : 'Update Liftgate to enable translation',
        'reset' =>
          zh
              ? '本机已重置，未能确认网关清理'
              : 'Local reset only. Gateway cleanup unconfirmed.',
        'empty' =>
          zh
              ? '点击刷新，加载当前 Antigravity 实例的模型'
              : 'Click refresh to load active Antigravity models',
        'unauthorized' => zh ? '请检查网关授权' : 'Check gateway access',
        'busy' => zh ? '会话忙，请稍后重试' : 'Session busy. Try again later.',
        'stopped' => zh ? '已停止' : 'Stopped',
        'stale' || 'target' =>
          zh ? '目标已变化，请刷新并重新确认' : 'Target changed. Refresh and confirm again.',
        'timeout' => zh ? '已超时，未自动重试' : 'Timed out. No automatic retry.',
        'offline' => zh ? '无法连接，请检查网关' : 'Check the gateway connection',
        _ =>
          zh
              ? '翻译未完成，请检查模型或重试'
              : 'Translation incomplete. Check the model or try again.',
      };
    }
    if (c.queued) return zh ? '等待上一段完成' : 'Queued';
    if (c.withdrawn) return zh ? '已撤回待发段' : 'Queue cleared';
    if (c.busy) {
      return c.result.isEmpty
          ? (zh ? '翻译中…' : 'Translating…')
          : (zh ? '正在输出…' : 'Streaming…');
    }
    if (c.turn case final turn?) {
      final cache = c.cacheBps;
      final percent = cache == null
          ? '—'
          : '${(cache / 100).toStringAsFixed(1)}%';
      final state = c.reused == true
          ? (zh ? '复用 · 第 $turn 段' : 'Reused · $turn')
          : (zh ? '新会话' : 'New session');
      return '$state  ·  ${zh ? "缓存" : "Cache"} $percent';
    }
    return null;
  }

  @override
  Widget build(BuildContext context) => ListenableBuilder(
    listenable: c,
    builder: (context, _) {
      final model = c.model;
      final notice = _notice;
      return Padding(
        padding: const EdgeInsets.symmetric(horizontal: 6),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Row(
              children: [
                Text(zh ? '自动检测' : 'Detect', style: context.caption),
                const SizedBox(width: 10),
                Text('→', style: context.caption),
                PopupMenuButton<String>(
                  tooltip: zh ? '目标语言' : 'Target language',
                  onSelected: (next) {
                    c.setLanguage(next == 'auto' ? null : next);
                    c.focus.requestFocus();
                  },
                  initialValue: c.automatic ? 'auto' : c.language,
                  itemBuilder: (_) => [
                    PopupMenuItem(
                      value: 'auto',
                      child: Text(zh ? '自动中英互译' : 'Auto · Chinese ↔ English'),
                    ),
                    for (final e in _languages.entries)
                      PopupMenuItem(value: e.key, child: Text(e.value)),
                  ],
                  child: Padding(
                    padding: const EdgeInsets.symmetric(
                      horizontal: 10,
                      vertical: 6,
                    ),
                    child: Row(
                      spacing: 5,
                      children: [
                        Text(_languages[c.language]!, style: context.body),
                        SymbolIcon.down.icon(context, size: 10),
                      ],
                    ),
                  ),
                ),
                const Spacer(),
                if (c.editor.text.isNotEmpty)
                  Command(SymbolIcon.close, zh ? '清空原文' : 'Clear text', () {
                    c.clear();
                    c.focus.requestFocus();
                  }),
              ],
            ),
            Focus(
              onKeyEvent: _handleKey,
              child: TextField(
                controller: c.editor,
                focusNode: c.focus,
                keyboardType: TextInputType.multiline,
                textInputAction: TextInputAction.newline,
                minLines: 3,
                maxLines: 5,
                style: context.body.copyWith(fontSize: 15, height: 1.4),
                onChanged: (_) => c.changed(),
                decoration: InputDecoration(
                  isDense: true,
                  hintText: zh ? '输入或粘贴文字' : 'Type or paste text',
                  hintStyle: context.body.copyWith(
                    color: context.colors.onSurfaceVariant,
                  ),
                  filled: true,
                  fillColor: context.colors.surfaceContainer,
                  contentPadding: const EdgeInsets.all(11),
                  border: OutlineInputBorder(
                    borderRadius: BorderRadius.circular(9),
                    borderSide: BorderSide.none,
                  ),
                ),
              ),
            ),
            const SizedBox(height: 6),
            Row(
              children: [
                Expanded(
                  child: Text(
                    c.tooLong
                        ? (zh ? '超过 8,000 字，请分段' : 'Limit 8,000 characters')
                        : (zh
                              ? 'Enter 翻译   Shift+Enter 换行'
                              : 'Enter to send · Shift+Enter for new line'),
                    style: context.caption.copyWith(
                      color: c.tooLong ? context.colors.error : null,
                    ),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                  ),
                ),
                if (c.busy)
                  PanelButton(
                    onTap: c.stop,
                    child: Text(zh ? '停止' : 'Stop', style: context.body),
                  ),
                PanelButton(
                  emphasized: c.canSubmit || c.queued,
                  onTap: c.queued
                      ? c.withdraw
                      : c.canSubmit
                      ? () {
                          c.submit();
                          c.focus.requestFocus();
                        }
                      : null,
                  child: Text(
                    c.queued
                        ? (zh ? '撤回' : 'Withdraw')
                        : c.busy && c.previous
                        ? (zh ? '排队翻译' : 'Queue')
                        : (zh ? '翻译 ↵' : 'Translate ↵'),
                    style: context.body.copyWith(
                      color: c.canSubmit || c.queued
                          ? context.colors.primary
                          : context.colors.onSurfaceVariant,
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                ),
              ],
            ),
            const SizedBox(height: 8),
            const Divider(),
            ConstrainedBox(
              constraints: const BoxConstraints(minHeight: 32),
              child: Row(
                children: [
                  Expanded(
                    child: Text(
                      [
                        if (c.previous) zh ? '上一段' : 'Previous',
                        ?notice,
                      ].join(' · '),
                      style: context.caption.copyWith(
                        color: c.failure != null || c.catalogError != null
                            ? context.warning
                            : null,
                      ),
                      maxLines: 2,
                      overflow: TextOverflow.ellipsis,
                    ),
                  ),
                  if (c.result.isNotEmpty && !c.busy && c.turn != null)
                    PanelButton(
                      onTap: copy,
                      child: Text(
                        copied ? (zh ? '已复制' : 'Copied') : (zh ? '复制' : 'Copy'),
                        style: context.caption.copyWith(
                          color: context.colors.primary,
                        ),
                      ),
                    ),
                ],
              ),
            ),
            SizedBox(
              height: 100,
              child: TranslationOutput(
                key: ValueKey(c.outputKey),
                text: c.result,
                previousText: c.queuedPredecessor,
                previousLabel: zh ? '上一段' : 'Previous',
                busy: c.busy,
                hint: zh ? '译文' : 'Translation',
              ),
            ),
            const SizedBox(height: 6),
            Row(
              children: [
                Expanded(
                  child: model == null
                      ? Text(
                          c.loading
                              ? (zh ? '正在读取模型…' : 'Loading models…')
                              : (zh ? '未选择可用模型' : 'No model selected'),
                          style: context.caption,
                        )
                      : PopupMenuButton<Model>(
                          tooltip: zh ? '选择实例与模型' : 'Provider and model',
                          initialValue: model,
                          itemBuilder: (_) => [
                            for (final m in c.choices)
                              PopupMenuItem(
                                value: m,
                                child: Text(
                                  '${m.provider} · ${m.id}',
                                  style: context.body,
                                ),
                              ),
                          ],
                          onSelected: c.choose,
                          child: Row(
                            spacing: 5,
                            children: [
                              Flexible(
                                child: Text(
                                  '${model.provider} · ${model.id}',
                                  style: context.caption,
                                  maxLines: 1,
                                  overflow: TextOverflow.ellipsis,
                                ),
                              ),
                              SymbolIcon.down.icon(context, size: 10),
                            ],
                          ),
                        ),
                ),
                if (c.independent)
                  Text(zh ? '仅本次独立' : 'One-off', style: context.caption),
                Command(
                  SymbolIcon.refresh,
                  zh ? '刷新模型列表' : 'Refresh catalog',
                  () => c.refresh(manual: true),
                  busy: c.loading,
                ),
                PopupMenuButton<String>(
                  tooltip: zh ? '翻译会话' : 'Translation session',
                  onSelected: (value) {
                    if (value == 'reset') {
                      c.reset();
                    } else {
                      c.setIndependent(!c.independent);
                    }
                  },
                  itemBuilder: (_) => [
                    CheckedPopupMenuItem(
                      value: 'once',
                      checked: c.independent,
                      child: Text(
                        zh
                            ? '仅本次独立翻译'
                            : 'Separate session for next translation',
                      ),
                    ),
                    PopupMenuItem(
                      value: 'reset',
                      enabled: !c.busy,
                      child: Text(
                        zh ? '重置会话并清空' : 'Reset session and clear text',
                      ),
                    ),
                  ],
                  child: Padding(
                    padding: const EdgeInsets.all(7),
                    child: Text('•••', style: context.caption),
                  ),
                ),
              ],
            ),
            Text(
              zh ? '提交后发给所选网关和模型，提供方可能留存内容或计费。' : 'Sent to this gateway and model. Provider retention and charges may apply.',
              style: context.caption,
            ),
          ],
        ),
      );
    },
  );
}
