import 'package:desktop_drop/desktop_drop.dart' as drop;
import 'package:material_ui/material_ui.dart';

import '../../app/sidebar_controller.dart';
import '../../theme/desktop_theme.dart';

class DropSurface extends StatelessWidget {
  const DropSurface({super.key, required this.c, required this.child});
  final SidebarController c;
  final Widget child;
  @override
  Widget build(BuildContext context) {
    if (!c.native) return child;
    final d = c.desktop;
    return drop.DropTarget(
      onEnter: (_) => c.setDrop(true),
      onLeave: () => c.setDrop(false),
      onDrop: (event) async {
        final paths = <String>[], texts = <String>[];
        var unsupported = false;
        for (final item in event.items) {
          switch (item) {
            case drop.DropFileItem(:final localPath, :final isPromised) ||
                drop.DropDirectoryItem(:final localPath, :final isPromised):
              if (localPath == null || isPromised) {
                unsupported = true;
              } else {
                paths.add(localPath);
              }
            case drop.DropStringItem(:final mimeType, :final value):
              if (mimeType.startsWith('text/plain') ||
                  mimeType == 'text/uri-list') {
                if (!value.trimLeft().toLowerCase().startsWith('file:')) {
                  texts.add(value);
                }
              }
          }
        }
        if (!unsupported && paths.isEmpty && texts.isNotEmpty) {
          await c.importText(texts.first);
          c.finishDrop();
          return;
        }
        c.openFiles();
        c.finishDrop();
        if (paths.isNotEmpty && !unsupported) {
          await d.run({'add': paths});
        } else {
          c.showToast(c.zh ? '请先保存到本机' : 'Save locally before dropping');
        }
      },
      child: Stack(
        fit: StackFit.expand,
        children: [
          child,
          if (d.showDrop)
            IgnorePointer(
              child: _DropHint(hover: d.hover, zh: c.zh),
            ),
        ],
      ),
    );
  }
}

class _DropHint extends StatelessWidget {
  const _DropHint({required this.hover, required this.zh});
  final bool hover, zh;

  @override
  Widget build(BuildContext context) {
    final colors = context.colors;
    final tint = colors.primary;
    final reduce = MediaQuery.disableAnimationsOf(context);
    return AnimatedContainer(
      duration: reduce ? Duration.zero : const Duration(milliseconds: 140),
      decoration: BoxDecoration(
        color: hover
            ? Color.alphaBlend(colors.primaryContainer, colors.surface)
            : colors.surface,
        borderRadius: BorderRadius.circular(context.mac ? 16 : 8),
        border: Border.all(
          color: tint.withValues(alpha: hover ? 1 : .44),
          width: hover ? 2 : 1,
        ),
      ),
      child: Center(
        child: TweenAnimationBuilder<double>(
          tween: Tween(begin: 0, end: 1),
          duration: reduce ? Duration.zero : const Duration(milliseconds: 280),
          curve: Curves.easeOutCubic,
          builder: (context, value, child) => Opacity(
            opacity: value,
            child: Transform.translate(
              offset: Offset(0, (1 - value) * 9),
              child: child,
            ),
          ),
          child: Row(
            mainAxisSize: MainAxisSize.min,
            spacing: 12,
            children: [
              AnimatedScale(
                scale: hover ? 1.15 : 1,
                duration: reduce
                    ? Duration.zero
                    : const Duration(milliseconds: 170),
                curve: Curves.easeOutBack,
                child: DecoratedBox(
                  decoration: BoxDecoration(
                    color: hover ? tint : colors.primaryContainer,
                    borderRadius: BorderRadius.circular(11),
                  ),
                  child: Padding(
                    padding: const EdgeInsets.all(9),
                    child: (hover ? SymbolIcon.down : SymbolIcon.folder).icon(
                      context,
                      size: 20,
                      color: hover ? colors.onPrimary : tint,
                    ),
                  ),
                ),
              ),
              Flexible(
                child: Text(
                  hover
                      ? (zh ? '松开加入待发送' : 'Release to add to draft')
                      : (zh ? '拖到这里添加文件' : 'Drop files here'),
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: context.title.copyWith(color: colors.onSurface),
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}
