import 'package:material_ui/material_ui.dart';

import '../../theme/desktop_theme.dart';

class QuotaBar extends StatelessWidget {
  const QuotaBar({super.key, required this.remaining, required this.color});
  final double remaining;
  final Color color;
  @override
  Widget build(BuildContext context) => ClipRRect(
    borderRadius: BorderRadius.circular(2),
    child: ColoredBox(
      color: context.colors.outlineVariant,
      child: Align(
        alignment: Alignment.centerLeft,
        child: FractionallySizedBox(
          widthFactor: (remaining / 100).clamp(0.0, 1.0),
          child: Container(height: 4, color: color),
        ),
      ),
    ),
  );
}
