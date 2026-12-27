import 'dart:io';
import 'dart:ui' show PlatformDispatcher;

enum DockPlacement {
  auto,
  top,
  bottomRight;

  static DockPlacement fromWire(String? raw) {
    switch (raw?.trim().toLowerCase()) {
      case 'top':
      case 'top-center':
      case 'notch':
        return DockPlacement.top;
      case 'bottom-right':
      case 'bottom':
      case 'corner':
      case 'right':
        return DockPlacement.bottomRight;
      default:
        return DockPlacement.auto;
    }
  }

  String toWire() {
    return switch (this) {
      DockPlacement.auto => 'auto',
      DockPlacement.top => 'top',
      DockPlacement.bottomRight => 'bottom-right',
    };
  }

  /// Resolves `auto` to macOS top-center bar or Windows/Linux bottom-right bar.
  DockPlacement resolvedForHost() {
    if (this != DockPlacement.auto) return this;
    return Platform.isMacOS ? DockPlacement.top : DockPlacement.bottomRight;
  }
}

/// Language preference for the Liftgate floating sidebar HUD.
/// Defaults to `auto`, following the operating system's preferred language
/// (Chinese on any `zh*` locale, English otherwise).
enum SidebarLocale {
  auto,
  zh,
  en;

  static SidebarLocale fromWire(String? raw) {
    final normalized = raw?.trim().toLowerCase() ?? '';
    if (normalized.isEmpty || normalized == 'auto' || normalized == 'system') {
      return SidebarLocale.auto;
    }
    if (isChineseTag(normalized) || normalized == 'chinese') {
      return SidebarLocale.zh;
    }
    if (normalized == 'en' ||
        normalized.startsWith('en-') ||
        normalized.startsWith('en_') ||
        normalized == 'english') {
      return SidebarLocale.en;
    }
    return SidebarLocale.auto;
  }

  String toWire() {
    return switch (this) {
      SidebarLocale.auto => 'auto',
      SidebarLocale.zh => 'zh',
      SidebarLocale.en => 'en',
    };
  }

  /// Returns true when `raw` names any Chinese locale tag (for example `zh`,
  /// `zh-CN`, `zh_Hans`, `zh_TW.UTF-8`).
  static bool isChineseTag(String? raw) {
    if (raw == null) return false;
    final trimmed = raw.trim().toLowerCase();
    if (!trimmed.startsWith('zh')) return false;
    if (trimmed.length == 2) return true;
    final next = trimmed[2];
    return next == '-' || next == '_' || next == '.' || next == '@';
  }

  bool resolveIsZh({bool? systemIsZhOverride}) {
    if (this != SidebarLocale.auto) return this == SidebarLocale.zh;
    if (systemIsZhOverride != null) return systemIsZhOverride;
    for (final loc in PlatformDispatcher.instance.locales) {
      if (loc.languageCode.isNotEmpty) return isChineseTag(loc.languageCode);
    }
    return isChineseTag(Platform.localeName);
  }
}

class SidebarLaunchConfig {
  const SidebarLaunchConfig({
    this.stateDir,
    this.listen,
    this.remote,
    this.initialEdge,
    this.initialLocale,
    this.startExpanded = false,
  });

  final String? stateDir;
  final String? listen;
  final String? remote;
  final DockPlacement? initialEdge;
  final SidebarLocale? initialLocale;
  final bool startExpanded;

  factory SidebarLaunchConfig.fromArgs(List<String> args) {
    final values = <String, String>{};
    for (var i = 0; i < args.length; i++) {
      final option = args[i];
      if (!option.startsWith('--')) continue;
      final eq = option.indexOf('=');
      if (eq >= 0) {
        values[option.substring(2, eq)] = option.substring(eq + 1);
      } else if (i + 1 < args.length && !args[i + 1].startsWith('--')) {
        values[option.substring(2)] = args[++i];
      }
    }
    final lang =
        values['lang'] ??
        values['locale'] ??
        Platform.environment['LIFTGATE_LANG'];
    final edge = values['edge'];
    return SidebarLaunchConfig(
      stateDir: values['state-dir'] ?? Platform.environment['LIFTGATE_HOME'],
      listen: values['listen'] ?? values['port'],
      remote: values['remote'],
      initialEdge: edge == null ? null : DockPlacement.fromWire(edge),
      initialLocale: lang == null ? null : SidebarLocale.fromWire(lang),
      startExpanded: args.contains('--expanded'),
    );
  }

  Directory get sidebarDirectory {
    final home =
        Platform.environment[Platform.isWindows ? 'USERPROFILE' : 'HOME'];
    if (stateDir == null && home == null) throw StateError('Missing user home');
    return Directory('${stateDir ?? '$home/.liftgate'}/sidebar');
  }

  Map<String, dynamic> toRustConfigJson() => <String, dynamic>{
    if (stateDir != null) 'state_dir': stateDir,
    if (listen != null) 'listen': listen,
    if (remote != null) 'remote': remote,
  };
}

class SidebarPrefs {
  const SidebarPrefs({
    this.dockPlacement = DockPlacement.auto,
    this.pinned = false,
    this.showCompactBar = true,
    this.autoCollapseOnBlur = true,
    this.refreshSeconds = 30,
    this.locale = SidebarLocale.auto,
    this.showOfflineInstances = false,
    this.targetOverride,
  });

  final DockPlacement dockPlacement;
  final bool pinned;
  final bool showCompactBar;
  final bool autoCollapseOnBlur;
  final int refreshSeconds;
  final SidebarLocale locale;
  final bool showOfflineInstances;
  final String? targetOverride;

  SidebarPrefs copyWith({
    DockPlacement? dockPlacement,
    bool? pinned,
    bool? showCompactBar,
    bool? autoCollapseOnBlur,
    int? refreshSeconds,
    SidebarLocale? locale,
    bool? showOfflineInstances,
    String? targetOverride,
    bool clearTargetOverride = false,
  }) {
    return SidebarPrefs(
      dockPlacement: dockPlacement ?? this.dockPlacement,
      pinned: pinned ?? this.pinned,
      showCompactBar: showCompactBar ?? this.showCompactBar,
      autoCollapseOnBlur: autoCollapseOnBlur ?? this.autoCollapseOnBlur,
      refreshSeconds: refreshSeconds ?? this.refreshSeconds,
      locale: locale ?? this.locale,
      showOfflineInstances: showOfflineInstances ?? this.showOfflineInstances,
      targetOverride: clearTargetOverride
          ? null
          : (targetOverride ?? this.targetOverride),
    );
  }

  factory SidebarPrefs.fromJson(Map<String, dynamic> json) {
    final refreshRaw = (json['refresh_seconds'] as num?)?.toInt() ?? 30;
    final rawLocale = json['locale'] as String?;
    final legacyZh = json['locale_zh'] as bool?;
    final locale = rawLocale != null
        ? SidebarLocale.fromWire(rawLocale)
        : (legacyZh != null
              ? (legacyZh ? SidebarLocale.zh : SidebarLocale.en)
              : SidebarLocale.auto);
    return SidebarPrefs(
      dockPlacement: DockPlacement.fromWire(json['dock_placement'] as String?),
      pinned: (json['pinned'] as bool?) ?? false,
      showCompactBar: (json['show_compact_bar'] as bool?) ?? true,
      autoCollapseOnBlur: (json['auto_collapse_on_blur'] as bool?) ?? true,
      refreshSeconds: refreshRaw.clamp(10, 300),
      locale: locale,
      showOfflineInstances: (json['show_offline_instances'] as bool?) ?? false,
      targetOverride: json['target_override'] as String?,
    );
  }

  Map<String, dynamic> toJson() => <String, dynamic>{
    'dock_placement': dockPlacement.toWire(),
    'pinned': pinned,
    'show_compact_bar': showCompactBar,
    'auto_collapse_on_blur': autoCollapseOnBlur,
    'refresh_seconds': refreshSeconds,
    'locale': locale.toWire(),
    'show_offline_instances': showOfflineInstances,
    if (targetOverride != null) 'target_override': targetOverride,
  };
}
