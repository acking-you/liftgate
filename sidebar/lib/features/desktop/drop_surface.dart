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
        c.setDrop(false);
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
                if (value.trimLeft().toLowerCase().startsWith('file:')) {
                  unsupported = true;
                } else {
                  texts.add(value);
                }
              }
          }
        }
        if (paths.isNotEmpty && !unsupported) {
          c.openFiles();
          await d.run({'add': paths});
        } else if (!unsupported && texts.isNotEmpty) {
          await c.importText(texts.first);
        } else {
          c.openFiles();
          c.showToast(c.zh ? '请先保存到本机' : 'Save locally before dropping');
        }
      },
      child: Stack(
        fit: StackFit.expand,
        children: [
          child,
          if (d.hover)
            IgnorePointer(
              child: DecoratedBox(
                decoration: BoxDecoration(
                  color: context.colors.primaryContainer,
                  border: Border.all(color: context.colors.primary, width: 1.5),
                  borderRadius: BorderRadius.circular(context.mac ? 16 : 8),
                ),
                child: Center(
                  child: Text(
                    d.summary,
                    style: context.title.copyWith(
                      color: context.colors.primary,
                    ),
                  ),
                ),
              ),
            ),
        ],
      ),
    );
  }
}
