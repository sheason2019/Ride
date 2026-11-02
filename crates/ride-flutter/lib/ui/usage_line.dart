import 'package:fluent_ui/fluent_ui.dart';

import '../app_state.dart';

/// What the conversation spent and how much of its context it takes, under
/// the composer: `↑input ↓output Rcache_read CHhit% used/window`.
class UsageLine extends StatelessWidget {
  const UsageLine({super.key, required this.ride});

  final Ride ride;

  @override
  Widget build(BuildContext context) {
    final theme = FluentTheme.of(context);
    final record = ride.selected == null
        ? const <String, dynamic>{}
        : ride.recordOf(ride.selected!) ?? const <String, dynamic>{};
    final parts = _usage(record);
    if (parts.isEmpty) return const SizedBox.shrink();
    final style = TextStyle(
      fontFamily: 'Consolas',
      fontSize: 11,
      color: theme.resources.textFillColorSecondary,
    );
    return Row(
      children: [
        Expanded(
          child: Wrap(
            spacing: 6,
            runSpacing: 6,
            children: [for (final part in parts) Text(part, style: style)],
          ),
        ),
      ],
    );
  }
}

/// The domain's blocks, one each, plus how much of the context it takes.
List<String> _usage(Map<String, dynamic> agent) {
  final parts = ((agent['usage_parts'] as List?) ?? const [])
      .whereType<String>()
      .toList();
  final context = agent['context_label'];
  if (context is String && context.isNotEmpty) parts.add(context);
  return parts;
}
