import '../gateway/snapshot.dart';

enum ActivityMode {
  daily,
  weekly,
  cumulative;

  List<SidebarDayPoint> series(SidebarUsage usage) => switch (this) {
    daily => usage.heatmap,
    weekly => usage.weeklySeries,
    cumulative => usage.cumulativeSeries,
  };
}
