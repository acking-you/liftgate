import 'package:material_ui/material_ui.dart';

/// Obsidian translucent glass design tokens calibrated to the dark floating HUD aesthetic.
abstract final class ObsidianColors {
  static const Color panelTop = Color(0xF2121319);
  static const Color panelBottom = Color(0xF50A0B0F);
  static const Color cardSurface = Color(0xFF15171E);
  static const Color cardElevated = Color(0xFF1D202A);
  static const Color pillBackground = Color(0xEB0E1016);
  static const Color pillHover = Color(0xF5181B24);
  static const Color chipIdle = Color(0xFF181A22);
  static const Color chipActive = Color(0xFF2B2E39);
  static const Color borderSubtle = Color(0x19FFFFFF);
  static const Color borderMedium = Color(0x2BFFFFFF);
  static const Color borderActive = Color(0x45FFFFFF);

  static const Color textPrimary = Color(0xFFF6F7FB);
  static const Color textSecondary = Color(0xFFA2A7B5);
  static const Color textMuted = Color(0xFF6F7482);

  static const Color quotaHealthyStart = Color(0xFF27E54C);
  static const Color quotaHealthyEnd = Color(0xFF1CD156);
  static const Color quotaWarn = Color(0xFFF5AD27);
  static const Color quotaCritical = Color(0xFFFF4D5E);
  static const Color quotaTrack = Color(0xFF23262F);

  static const Color accentIndigo = Color(0xFF8A94FF);
  static const Color accentCyan = Color(0xFF39D5FF);

  static const List<Color> heatmapRamp = <Color>[
    Color(0xFF1C1E26),
    Color(0xFF363945),
    Color(0xFF606575),
    Color(0xFF9EA3B4),
    Color(0xFFF2F4FA),
  ];

  static Color quotaColorForRemaining(double? pct, {bool blocked = false}) {
    if (blocked) return quotaCritical;
    if (pct == null) return textMuted;
    if (pct <= 15) return quotaCritical;
    if (pct <= 40) return quotaWarn;
    return quotaHealthyStart;
  }
}

ThemeData buildObsidianTheme() {
  return ThemeData(
    useMaterial3: true,
    brightness: Brightness.dark,
    scaffoldBackgroundColor: Colors.transparent,
    canvasColor: Colors.transparent,
    colorScheme: const ColorScheme.dark(
      surface: ObsidianColors.cardSurface,
      primary: ObsidianColors.quotaHealthyStart,
      secondary: ObsidianColors.accentIndigo,
      onSurface: ObsidianColors.textPrimary,
    ),
    textTheme: const TextTheme(
      bodyMedium: TextStyle(
        color: ObsidianColors.textPrimary,
        fontSize: 13,
        letterSpacing: -0.1,
      ),
      bodySmall: TextStyle(
        color: ObsidianColors.textSecondary,
        fontSize: 11.5,
      ),
    ),
    tooltipTheme: TooltipThemeData(
      decoration: BoxDecoration(
        color: const Color(0xF5191B23),
        borderRadius: BorderRadius.circular(8),
        border: Border.all(color: ObsidianColors.borderMedium),
      ),
      textStyle: const TextStyle(
        color: ObsidianColors.textPrimary,
        fontSize: 11.5,
        height: 1.35,
      ),
    ),
  );
}

const List<FontFeature> tabularDigits = <FontFeature>[
  FontFeature.tabularFigures(),
];
