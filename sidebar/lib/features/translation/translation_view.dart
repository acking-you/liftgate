import 'dart:async';

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../../theme/desktop_theme.dart';
import '../../ui/panel_button.dart';
import 'translation_controller.dart';
import 'translation_output.dart';

const _actions = {
  'translate': ('翻译', 'Translate'),
  'polish': ('润色', 'Polish'),
  'rewrite': ('改写', 'Rewrite'),
  'summarize': ('摘要', 'Summarize'),
  'explain': ('解释', 'Explain'),
  'ask': ('提问', 'Ask'),
};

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
    this.onChat,
    this.onOcr,
    required this.zh,
  });
  final TranslationController controller;
  final VoidCallback? onChat, onOcr;
  final bool zh;

  @override
  State<TranslationView> createState() => _TranslationViewState();
}

class _TranslationViewState extends State<TranslationView> {
  TranslationController get c => widget.controller;
  bool get zh => widget.zh;
  String label(String purpose) =>
      zh ? _actions[purpose]!.$1 : _actions[purpose]!.$2;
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
    // Let the platform input context handle candidate keys, including
    // Return, arrows and Space, before Flutter's editing shortcuts.
    if (c.composing) return KeyEventResult.skipRemainingHandlers;
    if (event.logicalKey != LogicalKeyboardKey.enter &&
        event.logicalKey != LogicalKeyboardKey.numpadEnter) {
      return KeyEventResult.ignored;
    }
    if (HardwareKeyboard.instance.isShiftPressed) {
      return KeyEventResult.ignored;
    }
    if (event is KeyDownEvent) c.submit();
    return KeyEventResult.handled;
  }

  Future<void> copy() async {
    if (c.desktop?.connectable == true) {
      final data = await c.desktop!.call({'copy': c.result});
      if (data?['ok'] != true) return;
    } else {
      await Clipboard.setData(ClipboardData(text: c.result));
    }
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
        'session_save' => zh ? '已重置，无法保存新会话。重启后请再次重置。' : 'Reset, but the new session could not be saved. Reset again after restarting.',
        'reset' =>
          zh
              ? '本机已重置，未能确认网关清理'
              : 'Local reset only. Gateway cleanup unconfirmed.',
        'empty' =>
          zh
              ? '请配置 Responses 实例或刷新当前 Antigravity 模型'
              : 'Configure Responses or refresh active Antigravity models',
        'unauthorized' =>
          zh ? '请检查网关或模型授权' : 'Check gateway or provider access',
        'quota' => zh ? '模型额度已用完' : 'Provider quota exhausted',
        'rate_limit' => zh ? '已限流，请稍后再试' : 'Rate limited. Try later.',
        'too_long' => zh ? '结果过长，请分段' : 'Result too long. Split the text.',
        'tool' => zh ? '已阻止工具调用' : 'Tool call blocked',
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
          ? (zh ? '正在处理…' : 'Working…')
          : (zh ? '正在输出…' : 'Streaming…');
    }
    if (c.turn case final turn?) {
      final cache = c.cacheBps;
      final percent = cache == null
          ? '—'
          : '${(cache / 100).toStringAsFixed(1)}%';
      final state = switch (c.mode) {
        'cache_key' when turn > 1 => zh ? '复用缓存键' : 'Reused cache key',
        'cache_key' => zh ? '新缓存键' : 'New cache key',
        'stateless' => zh ? '独立请求' : 'Stateless',
        _ =>
          c.reused == true
              ? (zh ? '复用 · 第 $turn 段' : 'Reused · $turn')
              : (zh ? '新会话' : 'New session'),
      };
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
                PopupMenuButton<String>(
                  tooltip: zh ? '文本操作' : 'Text action',
                  initialValue: c.purpose,
                  onSelected: (v) {
                    c.setPurpose(v);
                    c.focus.requestFocus();
                  },
                  itemBuilder: (_) => [
                    for (final key in _actions.keys)
                      PopupMenuItem(value: key, child: Text(label(key))),
                  ],
                  child: Padding(
                    padding: const EdgeInsets.symmetric(vertical: 6),
                    child: Row(
                      children: [
                        Text(label(c.purpose), style: context.body),
                        const SizedBox(width: 4),
                        SymbolIcon.down.icon(context, size: 10),
                      ],
                    ),
                  ),
                ),
                const SizedBox(width: 12),
                ConstrainedBox(
                  constraints: const BoxConstraints(maxWidth: 60),
                  child: Text(
                    c.source?.toUpperCase() ?? (zh ? '自动检测' : 'Detect'),
                    style: context.caption,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                  ),
                ),
                const SizedBox(width: 10),
                PanelButton(
                  onTap: () {
                    final target = c.language == 'english'
                        ? 'chinese'
                        : 'english';
                    if (!c.busy && c.turn != null && !c.previous) {
                      c.fill(c.result);
                    }
                    c.setLanguage(target);
                  },
                  child: Text(
                    '⇄',
                    style: context.body.copyWith(color: context.colors.primary),
                  ),
                ),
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
                autofocus: true,
                keyboardType: TextInputType.multiline,
                textInputAction: TextInputAction.newline,
                minLines: 3,
                maxLines: 5,
                style: context.body.copyWith(fontSize: 15, height: 1.4),
                onChanged: (_) => c.changed(edit: true),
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
                              ? 'Enter 提交   Shift+Enter 换行'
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
                        ? (zh ? '排队' : 'Queue')
                        : '${label(c.purpose)} ↵',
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
                  if (c.selectionToken != null &&
                      !c.busy &&
                      !c.previous &&
                      c.turn != null)
                    PanelButton(
                      onTap: () async {
                        final ok = await c.replace();
                        if (!ok) {
                          c.desktop?.notice(
                            zh
                                ? '选区变化，请复制'
                                : 'Selection changed. Copy instead.',
                          );
                        }
                      },
                      child: Text(
                        zh ? '替换' : 'Replace',
                        style: context.caption,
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
                hint: c.purpose == 'translate'
                    ? (zh ? '译文' : 'Translation')
                    : (zh ? '结果' : 'Result'),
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
                    if (value == 'chat') {
                      widget.onChat?.call();
                      c.desktop?.notice(
                        zh ? '请在新会话手动粘贴' : 'Paste manually into a new chat',
                      );
                    } else if (value == 'save') {
                      c.desktop?.save(c.result).then((ok) {
                        c.desktop?.notice(
                          ok
                              ? (zh ? '已保存' : 'Saved')
                              : (zh ? '请选择新文件名' : 'Choose a new file name'),
                        );
                      });
                    } else if (value == 'ocr') {
                      widget.onOcr?.call();
                    } else if (value == 'paste') {
                      Clipboard.getData(Clipboard.kTextPlain).then((v) {
                        if (mounted && v?.text != null) c.fill(v!.text!);
                      });
                    } else if (value == 'reset') {
                      c.reset();
                    } else {
                      c.setIndependent(!c.independent);
                    }
                  },
                  itemBuilder: (_) => [
                    if (widget.onOcr != null)
                      PopupMenuItem(
                        value: 'ocr',
                        child: Text(zh ? '截图识别文字' : 'Capture text locally'),
                      ),
                    PopupMenuItem(
                      value: 'paste',
                      child: Text(zh ? '粘贴为原文' : 'Paste as source'),
                    ),
                    if (!c.busy && c.turn != null) ...[
                      PopupMenuItem(
                        value: 'save',
                        child: Text(zh ? '另存结果' : 'Save as new file'),
                      ),
                      PopupMenuItem(
                        value: 'chat',
                        child: Text(
                          zh
                              ? '在 Web 中继续 · 手动粘贴'
                              : 'Open Web chat · paste manually',
                        ),
                      ),
                    ],
                    CheckedPopupMenuItem(
                      value: 'once',
                      checked: c.independent,
                      child: Text(
                        zh
                            ? '仅本次独立处理'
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
