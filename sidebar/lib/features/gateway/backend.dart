import 'snapshot.dart';

/// Actions carry both the selected profile and the origin shown on screen.
typedef SidebarTarget = ({String? selected, String origin});

abstract interface class TranslationBackend {
  Future<JsonMap> translation(JsonMap command);
}

abstract interface class SidebarBackend {
  Future<SidebarSnapshot> fetchSnapshot({
    required bool refreshQuota,
    String? targetOverride,
  });

  Future<void> setActiveProvider(SidebarTarget target, String providerId);
  Future<void> openWebRoute(SidebarTarget target, String? route);
  Future<void> startLocalGateway(SidebarTarget target);
}
