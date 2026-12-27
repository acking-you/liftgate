import 'package:material_ui/material_ui.dart';
import 'package:flutter_svg/flutter_svg.dart';

/// Clean crisp vector brand icons for Liftgate's provider drivers & popular endpoints.
class BrandIcon extends StatelessWidget {
  const BrandIcon({
    super.key,
    required this.brandKey,
    this.size = 16,
    this.monochromeColor,
    this.withBadge = false,
  });

  final String brandKey;
  final double size;
  final Color? monochromeColor;
  final bool withBadge;

  @override
  Widget build(BuildContext context) {
    final svg = _svgFor(brandKey);
    final effectiveColor =
        monochromeColor ??
        (withBadge && _isSingleColor(brandKey)
            ? iconTintOnBadge(brandKey)
            : null);
    final iconWidget = svg != null
        ? SvgPicture.string(
            svg,
            width: size,
            height: size,
            colorFilter: effectiveColor != null
                ? ColorFilter.mode(effectiveColor, BlendMode.srcIn)
                : null,
          )
        : Icon(
            Icons.hub_rounded,
            size: size,
            color: effectiveColor ?? Colors.white,
          );

    if (!withBadge) return iconWidget;

    return Container(
      width: size + 8,
      height: size + 8,
      decoration: BoxDecoration(
        color: _badgeBg(brandKey),
        borderRadius: BorderRadius.circular(7),
        border: Border.all(color: const Color(0x22FFFFFF), width: 0.8),
      ),
      alignment: Alignment.center,
      child: iconWidget,
    );
  }

  static bool _isSingleColor(String key) {
    return key != 'antigravity' && key != 'gemini' && key != 'liftgate';
  }

  static Color _badgeBg(String key) {
    return switch (key) {
      'codex' || 'openai' => const Color(0xFFFAFAFC),
      'antigravity' => const Color(0xFFEFF5FF),
      'deepseek' => const Color(0xFFEAF2FF),
      'claude' => const Color(0xFF2B1F19),
      'gemini' => const Color(0xFF182238),
      'grok' => const Color(0xFF181920),
      'codebuddy' => const Color(0xFF102823),
      _ => const Color(0xFF1F222D),
    };
  }

  static Color iconTintOnBadge(String key) {
    return switch (key) {
      'codex' || 'openai' => const Color(0xFF121318),
      'antigravity' => const Color(0xFF2563EB),
      'deepseek' => const Color(0xFF2B6EF2),
      'claude' => const Color(0xFFE68A5C),
      'gemini' => const Color(0xFF7CA7FF),
      'grok' => const Color(0xFFF5F7FC),
      'codebuddy' => const Color(0xFF1CD99C),
      _ => const Color(0xFFE9ECF5),
    };
  }

  static String? _svgFor(String key) {
    switch (key) {
      case 'codex':
      case 'openai':
        return _openaiSvg;
      case 'antigravity':
        return _antigravitySvg;
      case 'deepseek':
        return _deepseekSvg;
      case 'claude':
        return _claudeSvg;
      case 'gemini':
        return _geminiSvg;
      case 'grok':
        return _grokSvg;
      case 'codebuddy':
        return _codebuddySvg;
      case 'pi':
        return _piSvg;
      case 'omp':
        return _ompSvg;
      case 'liftgate':
        return _liftgateSvg;
      default:
        return _liftgateSvg;
    }
  }
}

const String _openaiSvg = '''
<svg viewBox="0 0 24 24" xmlns="http://www.w3.org/2000/svg" fill="currentColor">
  <path d="M22.282 9.821a5.985 5.985 0 0 0-.516-4.91 6.046 6.046 0 0 0-6.51-2.9A6.065 6.065 0 0 0 4.981 4.18a5.985 5.985 0 0 0-3.998 2.9 6.046 6.046 0 0 0 .743 7.097 5.98 5.98 0 0 0 .51 4.911 6.051 6.051 0 0 0 6.515 2.9A5.985 5.985 0 0 0 13.26 24a6.056 6.056 0 0 0 5.772-4.206 5.99 5.99 0 0 0 3.997-2.9 6.056 6.056 0 0 0-.747-7.073zM13.26 22.43a4.476 4.476 0 0 1-2.876-1.04l.141-.081 4.779-2.758a.795.795 0 0 0 .392-.681v-6.737l2.02 1.168a.071.071 0 0 1 .038.052v5.583a4.504 4.504 0 0 1-4.494 4.494zM3.6 18.304a4.47 4.47 0 0 1-.535-3.014l.142.085 4.783 2.759a.771.771 0 0 0 .78 0l5.843-3.369v2.332a.08.08 0 0 1-.033.062L9.74 19.95a4.5 4.5 0 0 1-6.14-1.646zM2.34 7.896a4.485 4.485 0 0 1 2.366-1.973V11.6a.766.766 0 0 0 .388.676l5.815 3.355-2.02 1.168a.076.076 0 0 1-.071 0l-4.83-2.786A4.504 4.504 0 0 1 2.34 7.872zm16.597 3.855l-5.833-3.387L15.119 7.2a.076.076 0 0 1 .071 0l4.83 2.791a4.494 4.494 0 0 1-.676 8.105v-5.678a.79.79 0 0 0-.407-.667zm2.01-3.023l-.141-.085-4.774-2.782a.776.776 0 0 0-.785 0L9.409 9.23V6.897a.066.066 0 0 1 .028-.061l4.83-2.787a4.5 4.5 0 0 1 6.68 4.66zm-12.64 4.135l-2.02-1.164a.08.08 0 0 1-.038-.057V6.075a4.5 4.5 0 0 1 7.375-3.453l-.142.08L8.704 5.46a.795.795 0 0 0-.393.681zm1.097-2.365l2.602-1.5 2.607 1.5v2.999l-2.597 1.5-2.607-1.5z"/>
</svg>
''';

const String _antigravitySvg = '''
<svg viewBox="0 0 24 24" xmlns="http://www.w3.org/2000/svg">
  <defs>
    <linearGradient id="ag" x1="0%" y1="0%" x2="100%" y2="100%">
      <stop offset="0%" stop-color="#3B82F6"/>
      <stop offset="50%" stop-color="#22C55E"/>
      <stop offset="100%" stop-color="#F59E0B"/>
    </linearGradient>
  </defs>
  <path d="M21.2 21.8c1.1.8 2.6.2 1.2-1.2C17.4 15.6 18.4 2 12 2 5.6 2 6.6 15.6 1.6 20.6c-1.5 1.5.1 2 1.2 1.2 4.8-3.3 4.5-9.1 9.2-9.1 4.7 0 4.4 5.8 9.2 9.1z" fill="url(#ag)"/>
</svg>
''';

const String _deepseekSvg = '''
<svg viewBox="0 0 24 24" xmlns="http://www.w3.org/2000/svg" fill="currentColor">
  <path d="M21.4 7.8c-.5-.6-1.4-.3-1.9.3-.4.5-.8 1.2-1.2 1.6-.6-2.8-3-5.1-6.2-5.4-1.7-.2-3.5.3-4.9 1.3-.9-.4-2.1-.6-3.1-.1-.5.2-.7.8-.4 1.3.4.6 1 .9 1.6 1.1-.8 1.4-1.1 3.1-.8 4.8.7 3.7 4 6.5 7.9 6.6 3.5.1 6.7-2 7.9-5.3.7-1.9 1.8-5.3 1.1-6.2zM9.2 11.4a1.1 1.1 0 1 1 0-2.2 1.1 1.1 0 0 1 0 2.2zm5.6 2.8c-1.1.9-2.8 1-4.1.3-.4-.2-.5-.7-.3-1 .2-.4.7-.5 1-.3.8.4 1.8.4 2.5-.2.3-.3.8-.2 1.1.1.2.4.2.9-.2 1.1z"/>
</svg>
''';

const String _claudeSvg = '''
<svg viewBox="0 0 24 24" xmlns="http://www.w3.org/2000/svg" fill="currentColor">
  <path d="M12 2l1.9 6.3 5.5-3.7-3.7 5.5L22 12l-6.3 1.9 3.7 5.5-5.5-3.7L12 22l-1.9-6.3-5.5 3.7 3.7-5.5L2 12l6.3-1.9-3.7-5.5 5.5 3.7z"/>
</svg>
''';

const String _geminiSvg = '''
<svg viewBox="0 0 24 24" xmlns="http://www.w3.org/2000/svg">
  <defs>
    <linearGradient id="gm" x1="0%" y1="0%" x2="100%" y2="100%">
      <stop offset="0%" stop-color="#60A5FA"/>
      <stop offset="100%" stop-color="#A78BFA"/>
    </linearGradient>
  </defs>
  <path d="M12 2C12.8 7.5 16.5 11.2 22 12c-5.5.8-9.2 4.5-10 10-.8-5.5-4.5-9.2-10-10 5.5-.8 9.2-4.5 10-10z" fill="url(#gm)"/>
</svg>
''';

const String _grokSvg = '''
<svg viewBox="0 0 24 24" xmlns="http://www.w3.org/2000/svg" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round">
  <circle cx="12" cy="12" r="8"/>
  <path d="M4.5 19.5L19.5 4.5"/>
</svg>
''';

const String _codebuddySvg = '''
<svg viewBox="0 0 24 24" xmlns="http://www.w3.org/2000/svg" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round">
  <polyline points="8 7 3 12 8 17"/>
  <polyline points="16 7 21 12 16 17"/>
  <line x1="13.5" y1="5" x2="10.5" y2="19"/>
</svg>
''';

const String _piSvg = '''
<svg viewBox="0 0 24 24" xmlns="http://www.w3.org/2000/svg" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round">
  <path d="M3.5 8.5c0-2 1.2-3 3.2-3h13.8"/>
  <path d="M9.3 5.5c0 5.4-.9 10-3.1 13.4"/>
  <path d="M15.6 5.5v10.2c0 2.2.9 3.2 2.8 3.2"/>
</svg>
''';

const String _ompSvg = '''
<svg viewBox="0 0 24 24" xmlns="http://www.w3.org/2000/svg" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round">
  <circle cx="12" cy="12" r="8.5"/>
  <path d="M9.5 8.5v7M14.5 8.5v7M8 9h8"/>
</svg>
''';

const String _liftgateSvg = '''
<svg viewBox="0 0 64 64" xmlns="http://www.w3.org/2000/svg">
  <rect x="2" y="2" width="60" height="60" rx="14" fill="#181B24" stroke="#363B4C" stroke-width="2"/>
  <rect x="15" y="28" width="9" height="23" rx="2.5" fill="#E6E9F4"/>
  <rect x="40" y="28" width="9" height="23" rx="2.5" fill="#E6E9F4"/>
  <rect x="10" y="14" width="44" height="8" rx="2.5" fill="#27E54C"/>
</svg>
''';
