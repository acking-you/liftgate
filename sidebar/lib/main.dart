import 'package:material_ui/material_ui.dart';

import 'models/sidebar_models.dart';
import 'platform/desktop_shell.dart';
import 'state/sidebar_controller.dart';
import 'theme/obsidian_theme.dart';
import 'widgets/collapsed_pill.dart';
import 'widgets/expanded_panel.dart';

Future<void> main(List<String> args) async {
  WidgetsFlutterBinding.ensureInitialized();
  final launchConfig = SidebarLaunchConfig.fromArgs(args);
  final controller = SidebarController(
    launchConfig: launchConfig,
    shell: NativeDesktopShell(),
  );
  await controller.initialize();
  runApp(LiftgateSidebarApp(controller: controller));
}

class LiftgateSidebarApp extends StatelessWidget {
  const LiftgateSidebarApp({
    super.key,
    required this.controller,
  });

  final SidebarController controller;

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: controller,
      builder: (context, _) {
        return MaterialApp(
          title: controller.zh ? 'Liftgate 侧边栏' : 'Liftgate Sidebar',
          locale: controller.zh ? const Locale('zh') : const Locale('en'),
          debugShowCheckedModeBanner: false,
          theme: buildObsidianTheme(),
          home: _SidebarRootScaffold(controller: controller),
        );
      },
    );
  }
}

class _SidebarRootScaffold extends StatefulWidget {
  const _SidebarRootScaffold({required this.controller});

  final SidebarController controller;

  @override
  State<_SidebarRootScaffold> createState() => _SidebarRootScaffoldState();
}

class _SidebarRootScaffoldState extends State<_SidebarRootScaffold>
    with WidgetsBindingObserver {
  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    super.dispose();
  }

  @override
  void didChangeLocales(List<Locale>? locales) {
    widget.controller.handleSystemLocalesChanged();
  }

  @override
  Widget build(BuildContext context) {
    final controller = widget.controller;
    return ListenableBuilder(
      listenable: controller,
      builder: (context, _) {
        final expanded = controller.expanded;
        final isTopBar = controller.resolvedPlacement == DockPlacement.top;

        return Material(
          type: MaterialType.transparency,
          child: Padding(
            padding: expanded
                ? const EdgeInsets.all(4)
                : const EdgeInsets.symmetric(horizontal: 4, vertical: 3),
            child: AnimatedSwitcher(
              duration: const Duration(milliseconds: 180),
              switchInCurve: Curves.easeOutCubic,
              switchOutCurve: Curves.easeInCubic,
              child: expanded
                  ? KeyedSubtree(
                      key: const ValueKey<String>('expanded'),
                      child: ExpandedHudPanel(controller: controller),
                    )
                  : Align(
                      key: const ValueKey<String>('collapsed'),
                      alignment: isTopBar
                          ? Alignment.topCenter
                          : Alignment.bottomRight,
                      child: CollapsedBarPill(
                        controller: controller,
                        onTap: () => controller.setExpanded(true),
                      ),
                    ),
            ),
          ),
        );
      },
    );
  }
}
