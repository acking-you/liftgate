import 'package:cupertino_ui/cupertino_ui.dart' show CupertinoIcons;
import 'package:fluentui_system_icons/fluentui_system_icons.dart';
import 'package:flutter/foundation.dart';
import 'package:material_ui/material_ui.dart';

const tabularDigits = [FontFeature.tabularFigures()];

ThemeData desktopTheme(Brightness brightness) {
  final mac = defaultTargetPlatform == TargetPlatform.macOS;
  final dark = brightness == Brightness.dark;
  // Keep roles and colors aligned with the console in web/src/theme.css.
  Color pair(int light, int night) => Color(dark ? night : light);
  final surface = pair(0xffffffff, 0xff131417);
  final accent = pair(0xff256abf, 0xff6da7ec);
  final text = pair(0xff0f1115, 0xffeceef2);
  final secondary = pair(0xff666c78, 0xff8d939e);
  final scheme = (dark ? const ColorScheme.dark() : const ColorScheme.light())
      .copyWith(
        primary: accent,
        onPrimary: pair(0xffffffff, 0xff0a1322),
        primaryContainer: pair(0xffe4eefb, 0x293987e5),
        secondary: pair(0xff2a78d6, 0xff3987e5),
        surface: surface,
        onSurface: text,
        onSurfaceVariant: secondary,
        surfaceContainerLow: pair(0xfff5f6f8, 0xff0c0d0f),
        surfaceContainer: pair(0xffffffff, 0xff1a1c20),
        surfaceContainerHighest: pair(0xfff0f2f5, 0xff0e0f11),
        outline: pair(0x290f1115, 0x26ffffff),
        outlineVariant: pair(0x170f1115, 0x14ffffff),
        error: pair(0xffb12a2a, 0xfff07c7c),
      );
  final body = TextStyle(fontSize: mac ? 13 : 14, color: text, height: 1.32);
  return ThemeData(
    colorScheme: scheme,
    fontFamily: switch (defaultTargetPlatform) {
      TargetPlatform.macOS => '.AppleSystemUIFont',
      TargetPlatform.windows => 'Segoe UI',
      _ => null,
    },
    textTheme: TextTheme(
      bodyMedium: body,
      bodySmall: body.copyWith(fontSize: mac ? 11.5 : 12, color: secondary),
      titleMedium: body.copyWith(
        fontSize: mac ? 15 : 17,
        fontWeight: FontWeight.w600,
      ),
    ),
    splashFactory: NoSplash.splashFactory,
    hoverColor: pair(0x0b0f1115, 0x0effffff),
    focusColor: accent.withValues(alpha: .18),
    dividerTheme: DividerThemeData(
      thickness: mac ? .5 : 1,
      space: 1,
      color: scheme.outlineVariant,
    ),
    scaffoldBackgroundColor: Colors.transparent,
    tooltipTheme: TooltipThemeData(
      waitDuration: const Duration(milliseconds: 480),
      decoration: BoxDecoration(
        color: scheme.surfaceContainer,
        borderRadius: BorderRadius.circular(mac ? 6 : 4),
        border: Border.all(color: scheme.outlineVariant),
        boxShadow: const [
          BoxShadow(
            color: Color(0x21000000),
            blurRadius: 8,
            offset: Offset(0, 2),
          ),
        ],
      ),
      textStyle: body.copyWith(fontSize: 12),
    ),
  );
}

extension DesktopStyle on BuildContext {
  bool get mac => Theme.of(this).platform == TargetPlatform.macOS;
  ColorScheme get colors => Theme.of(this).colorScheme;
  bool get dark => colors.brightness == Brightness.dark;
  TextStyle get caption => Theme.of(this).textTheme.bodySmall!;
  TextStyle get body => Theme.of(this).textTheme.bodyMedium!;
  TextStyle get title => Theme.of(this).textTheme.titleMedium!;
  Color get warning => dark ? const Color(0xfff3bb45) : const Color(0xff855600);
  Color get online => dark ? const Color(0xff4cc34c) : const Color(0xff0a6b0a);
  Color meterColor(double? value, {bool blocked = false}) {
    if (blocked || (value != null && value <= 15)) return colors.error;
    if (value == null) return colors.onSurfaceVariant;
    return value <= 40 ? warning : colors.primary;
  }
}

// Keep each command's glyph consistent in the toolbar and in lists.
enum SymbolIcon {
  clipboard(CupertinoIcons.doc_on_clipboard, FluentIcons.clipboard_20_regular),
  keyboard(CupertinoIcons.keyboard, FluentIcons.keyboard_20_regular),
  system(CupertinoIcons.desktopcomputer, FluentIcons.desktop_20_regular),
  folder(CupertinoIcons.folder, FluentIcons.folder_20_regular),
  file(CupertinoIcons.doc, FluentIcons.document_20_regular),
  expand(
    CupertinoIcons.arrow_up_left_arrow_down_right,
    FluentIcons.arrow_expand_20_regular,
  ),
  translate(FluentIcons.translate_20_regular, FluentIcons.translate_20_regular),
  back(CupertinoIcons.chevron_left, FluentIcons.arrow_left_20_regular),
  next(CupertinoIcons.chevron_right, FluentIcons.chevron_right_20_regular),
  up(CupertinoIcons.chevron_up, FluentIcons.chevron_up_20_regular),
  down(CupertinoIcons.chevron_down, FluentIcons.chevron_down_20_regular),
  close(CupertinoIcons.xmark, FluentIcons.dismiss_20_regular),
  refresh(CupertinoIcons.arrow_clockwise, FluentIcons.arrow_sync_20_regular),
  pin(CupertinoIcons.pin, FluentIcons.pin_20_regular),
  pinned(CupertinoIcons.pin_fill, FluentIcons.pin_20_filled),
  settings(CupertinoIcons.gear_alt, FluentIcons.settings_20_regular),
  web(CupertinoIcons.arrow_up_right_square, FluentIcons.open_20_regular),
  check(CupertinoIcons.checkmark, FluentIcons.checkmark_20_regular);

  const SymbolIcon(this.apple, this.fluent);
  final IconData apple, fluent;

  Icon icon(BuildContext context, {double? size, Color? color}) => Icon(
    context.mac ? apple : fluent,
    size: size ?? (context.mac ? 16 : 18),
    color: color ?? context.colors.onSurfaceVariant,
  );
}
