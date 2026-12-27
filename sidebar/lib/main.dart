import 'dart:async';
import 'dart:io';

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import 'models/sidebar_models.dart';
import 'platform/desktop_shell.dart';
import 'state/sidebar_controller.dart';
import 'theme/obsidian_theme.dart';
import 'widgets/collapsed_pill.dart';
import 'widgets/expanded_panel.dart';

void main(List<String> args) {
  WidgetsFlutterBinding.ensureInitialized();
  final shell = NativeDesktopShell();
  final config = SidebarLaunchConfig.fromArgs(args);
  final controller = SidebarController(launchConfig: config, shell: shell);
  if (!shell.claim(config, controller.reopen)) exit(0);
  // Size the native window immediately, without waiting for a network read.
  unawaited(controller.initialize());
  runApp(LiftgateSidebarApp(controller: controller));
}

class LiftgateSidebarApp extends StatefulWidget {
  const LiftgateSidebarApp({super.key, required this.controller});

  final SidebarController controller;

  @override
  State<LiftgateSidebarApp> createState() => _LiftgateSidebarAppState();
}

class _LiftgateSidebarAppState extends State<LiftgateSidebarApp>
    with WidgetsBindingObserver {
  final _theme = buildObsidianTheme();
  SidebarController get controller => widget.controller;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    FocusManager.instance.addEarlyKeyEventHandler(_shortcut);
  }

  @override
  void dispose() {
    FocusManager.instance.removeEarlyKeyEventHandler(_shortcut);
    WidgetsBinding.instance.removeObserver(this);
    super.dispose();
  }

  @override
  void didChangeLocales(List<Locale>? locales) =>
      controller.handleSystemLocalesChanged();

  final _refresh = SingleActivator(
    LogicalKeyboardKey.keyR,
    meta: Platform.isMacOS,
    control: !Platform.isMacOS,
  );

  // Hover tooltips otherwise consume Escape before the panel sees it.
  KeyEventResult _shortcut(KeyEvent event) {
    if (event is! KeyDownEvent) return KeyEventResult.ignored;
    final keyboard = HardwareKeyboard.instance;
    if (_refresh.accepts(event, keyboard)) {
      unawaited(controller.refresh(forceQuota: true));
      return KeyEventResult.handled;
    }
    const escape = SingleActivator(LogicalKeyboardKey.escape);
    if (!controller.expanded || !escape.accepts(event, keyboard)) {
      return KeyEventResult.ignored;
    }
    Tooltip.dismissAllToolTips();
    if (controller.showSettings || controller.showWebLinks) {
      controller.closeOverlays();
    } else if (controller.selectedInstance != null) {
      controller.selectOverview();
    } else {
      controller.setExpanded(false);
    }
    return KeyEventResult.handled;
  }

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: controller,
      builder: (context, _) => MaterialApp(
        title: controller.zh ? 'Liftgate 侧边栏' : 'Liftgate Sidebar',
        debugShowCheckedModeBanner: false,
        theme: _theme,
        home: Material(
          type: MaterialType.transparency,
          child: Padding(
            padding: controller.expanded
                ? const EdgeInsets.all(4)
                : const EdgeInsets.symmetric(horizontal: 4, vertical: 3),
            child: LayoutBuilder(
              builder: (context, size) {
                // Native resizing can straddle a Flutter frame. Never lay
                // out the expanded panel in a pill-sized window.
                if (controller.expanded && size.maxHeight >= 240) {
                  return ExpandedHudPanel(controller: controller);
                }
                return Align(
                  alignment: controller.resolvedPlacement == DockPlacement.top
                      ? Alignment.topCenter
                      : Alignment.bottomRight,
                  child: CollapsedBarPill(
                    controller: controller,
                    onTap: () => controller.setExpanded(true),
                  ),
                );
              },
            ),
          ),
        ),
      ),
    );
  }
}
