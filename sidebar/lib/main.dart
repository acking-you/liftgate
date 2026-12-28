import 'dart:async';
import 'dart:io';

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import 'features/desktop/drop_surface.dart';
import 'app/compact_bar.dart';
import 'app/sidebar_controller.dart';
import 'app/sidebar_panel.dart';
import 'config/sidebar_config.dart';
import 'platform/desktop_shell.dart';
import 'platform/gateway_ffi.dart';
import 'theme/desktop_theme.dart';

void main(List<String> args) {
  WidgetsFlutterBinding.ensureInitialized();
  final shell = NativeDesktopShell();
  final config = SidebarLaunchConfig.fromArgs(args);
  final controller = SidebarController(
    launchConfig: config,
    shell: shell,
    createBackend: () => RustSidebarClient(config),
  );
  if (!shell.claim(config, controller.reopen)) exit(0);
  // Size the native window immediately, without waiting for a network read.
  unawaited(controller.initialize());
  runApp(LiftgateSidebarApp(controller: controller, onHeight: shell.fitHeight));
}

class LiftgateSidebarApp extends StatefulWidget {
  const LiftgateSidebarApp({
    super.key,
    required this.controller,
    this.onHeight,
  });
  final ValueChanged<double>? onHeight;

  final SidebarController controller;

  @override
  State<LiftgateSidebarApp> createState() => _LiftgateSidebarAppState();
}

class _LiftgateSidebarAppState extends State<LiftgateSidebarApp>
    with WidgetsBindingObserver {
  final _navigator = GlobalKey<NavigatorState>();
  final _light = desktopTheme(Brightness.light);
  final _dark = desktopTheme(Brightness.dark);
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
    if (controller.expanded &&
        (controller.page == PanelPage.accounts ||
            controller.page == PanelPage.usage) &&
        _refresh.accepts(event, keyboard)) {
      unawaited(controller.gateway.refresh(forceQuota: true));
      return KeyEventResult.handled;
    }
    const escape = SingleActivator(LogicalKeyboardKey.escape);
    if (!controller.expanded || !escape.accepts(event, keyboard)) {
      return KeyEventResult.ignored;
    }
    if (controller.mover?.moving == true) {
      controller.mover?.finishMove(cancel: true);
      return KeyEventResult.handled;
    }
    if (controller.page == PanelPage.translation &&
        controller.translation.composing) {
      return KeyEventResult.skipRemainingHandlers;
    }
    Tooltip.dismissAllToolTips();
    if (_navigator.currentState?.canPop() == true) {
      _navigator.currentState!.pop();
    } else {
      controller.back();
    }
    return KeyEventResult.handled;
  }

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      navigatorKey: _navigator,
      title: 'Liftgate Sidebar',
      debugShowCheckedModeBanner: false,
      theme: _light,
      darkTheme: _dark,
      themeMode: ThemeMode.system,
      home: ListenableBuilder(
        listenable: controller,
        builder: (context, _) => Material(
          type: MaterialType.transparency,
          child: LayoutBuilder(
            builder: (context, size) {
              // A native resize can straddle a Flutter frame.
              final expanded = controller.expanded && size.maxHeight >= 220;
              final mac = context.mac;
              final scheme = context.colors;
              final radius = BorderRadius.circular(mac ? 16 : 8);
              return Material(
                color: mac && !MediaQuery.highContrastOf(context)
                    ? scheme.surface.withValues(alpha: .78)
                    : scheme.surface,
                shape: RoundedRectangleBorder(
                  borderRadius: radius,
                  side: BorderSide(
                    color: scheme.outlineVariant,
                    width: mac ? .5 : 1,
                  ),
                ),
                clipBehavior: Clip.antiAlias,
                // Keep a stable accessibility parent while replacing the body
                // and shrinking the native window in the same frame.
                child: DropSurface(
                  c: controller,
                  child: Semantics(
                    container: true,
                    explicitChildNodes: true,
                    child: expanded
                        ? ExpandedPanel(
                            controller: controller,
                            onHeight: widget.onHeight,
                          )
                        : CollapsedBar(controller: controller),
                  ),
                ),
              );
            },
          ),
        ),
      ),
    );
  }
}
