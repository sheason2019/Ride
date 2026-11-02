import 'package:fluent_ui/fluent_ui.dart';

import '../theme.dart';

/// A padding-free icon button under a tooltip: the shape every small action
/// in the chrome takes, so they share one hit area and one hover behaviour.
class IconAction extends StatelessWidget {
  const IconAction({
    super.key,
    required this.tooltip,
    required this.icon,
    required this.onPressed,
  });

  final String tooltip;
  final IconData icon;
  final VoidCallback? onPressed;

  @override
  Widget build(BuildContext context) {
    return Tooltip(
      message: tooltip,
      child: SizedBox(
        width: 30,
        height: 30,
        child: IconButton(
          icon: Icon(icon, size: 14),
          onPressed: onPressed,
          style: flatIconButtonStyle,
        ),
      ),
    );
  }
}
