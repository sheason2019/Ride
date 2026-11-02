import 'package:fluent_ui/fluent_ui.dart';

import '../theme.dart';

/// The header a full page draws above its content: a back button when the
/// page was pushed, the page's name, and whatever actions it owns.
class RidePageHeader extends StatelessWidget {
  const RidePageHeader({
    super.key,
    required this.title,
    this.onBack,
    this.actions = const [],
  });

  final String title;

  /// Leaves this page for the one below it; the back button shows when set.
  final VoidCallback? onBack;

  /// Buttons at the header's trailing edge.
  final List<Widget> actions;

  @override
  Widget build(BuildContext context) {
    return Container(
      height: 46,
      padding: const EdgeInsets.symmetric(horizontal: 12),
      child: Row(
        children: [
          if (onBack != null) ...[
            SizedBox(
              width: 30,
              height: 30,
              child: IconButton(
                icon: const Icon(FluentIcons.back, size: 14),
                onPressed: onBack,
                style: flatIconButtonStyle,
              ),
            ),
            const SizedBox(width: 6),
          ] else
            const SizedBox(width: 6),
          Expanded(
            child: Text(
              title,
              overflow: TextOverflow.ellipsis,
              style: const TextStyle(fontSize: 14, fontWeight: FontWeight.w600),
            ),
          ),
          for (final action in actions) ...[const SizedBox(width: 4), action],
        ],
      ),
    );
  }
}
