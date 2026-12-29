import 'package:material_ui/material_ui.dart';

import '../theme/desktop_theme.dart';
import '../platform/window_move.dart';

import 'panel_button.dart';

/// The header and footer stay docked as the content grows or scrolls.
/// Each page owns its scroll position, even when the body widget is reused.
class PanelFrame extends StatefulWidget {
  const PanelFrame({
    super.key,
    required this.title,
    required this.zh,
    required this.top,
    required this.onCollapse,
    required this.scrollKey,
    required this.child,
    required this.footer,
    this.mover,
    this.leading,
    this.actions = const [],
    this.onBack,
    this.onHeight,
  });
  final WindowMover? mover;
  final String title;
  final Object scrollKey;
  final Widget child, footer;
  final Widget? leading;
  final List<Widget> actions;
  final bool zh, top;
  final VoidCallback onCollapse;
  final VoidCallback? onBack;
  final ValueChanged<double>? onHeight;

  @override
  State<PanelFrame> createState() => _PanelFrameState();
}

class _PanelFrameState extends State<PanelFrame> {
  final _viewport = GlobalKey();
  final _body = GlobalKey();
  // The outer PageStorageKey belongs only to the scroll offset. Without
  // a boundary, an unkeyed ExpansionTile writes a bool under that same key.
  final _contentStorage = PageStorageBucket();

  final _scroll = ScrollController();

  @override
  void dispose() {
    _scroll.dispose();
    super.dispose();
  }

  bool _queued = false;
  void _scheduleMeasure() {
    if (_queued || widget.onHeight == null) return;
    _queued = true;
    WidgetsBinding.instance.addPostFrameCallback(_measure);
  }

  void _measure(Duration _) {
    _queued = false;
    if (!mounted) return;
    final body = _body.currentContext?.size;
    final viewport = _viewport.currentContext?.size;
    if (body == null || viewport == null) return;
    widget.onHeight?.call(context.size!.height - viewport.height + body.height);
  }

  @override
  Widget build(BuildContext context) {
    _scheduleMeasure();

    final zh = widget.zh;
    final top = widget.top;
    final collapse = zh ? '收起侧边栏' : 'Collapse sidebar';
    final toolbar = Padding(
      padding: const EdgeInsets.fromLTRB(8, 8, 8, 6),
      child: Row(
        children: [
          if (widget.onBack case final back?)
            Command(SymbolIcon.back, zh ? '返回' : 'Back', back),
          Expanded(
            child: MoveHandle(
              mover: widget.mover,
              child: PanelButton(
                onTap: widget.onCollapse,
                tooltip: collapse,
                child: Row(
                  spacing: 7,
                  children: [
                    ?widget.leading,
                    Flexible(
                      child: Text(
                        widget.title,
                        style: widget.onBack == null
                            ? context.title.copyWith(fontSize: 14)
                            : context.title,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                      ),
                    ),
                    if (top) SymbolIcon.up.icon(context, size: 12),
                  ],
                ),
              ),
            ),
          ),
          ...widget.actions,
        ],
      ),
    );
    Widget edge(Widget child) => GestureDetector(
      behavior: HitTestBehavior.opaque,
      excludeFromSemantics: true,
      onTap: widget.onCollapse,
      child: child,
    );
    return Column(
      children: [
        edge(toolbar),
        Expanded(
          child: SizedBox.expand(
            key: _viewport,
            child: ScrollConfiguration(
              behavior: ScrollConfiguration.of(context)
                  .copyWith(scrollbars: false),
              child: RawScrollbar(
                controller: _scroll,
                thumbVisibility: true,
                interactive: true,
                thickness: 5,
                crossAxisMargin: 2,
                radius: const Radius.circular(3),
                thumbColor: context.colors.onSurface.withValues(alpha: 0.32),
                child: SingleChildScrollView(
                  controller: _scroll,
                  key: PageStorageKey(widget.scrollKey),
                  child: NotificationListener<SizeChangedLayoutNotification>(
                    onNotification: (_) {
                      _scheduleMeasure();
                      return false;
                    },
                    child: SizeChangedLayoutNotifier(
                      child: Padding(
                        key: _body,
                        padding: const EdgeInsets.fromLTRB(8, 0, 8, 10),
                        child: PageStorage(
                          bucket: _contentStorage,
                          child: widget.child,
                        ),
                      ),
                    ),
                  ),
                ),
              ),
            ),
          ),
        ),
        const Divider(),
        edge(widget.footer),
      ],
    );
  }
}
