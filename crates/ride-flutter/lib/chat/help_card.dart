import 'package:fluent_ui/fluent_ui.dart';

import '../app_state.dart';
import '../l10n/l10n.dart';
import 'slash_commands.dart';

class HelpCard extends StatelessWidget {
  const HelpCard({
    super.key,
    required this.ride,
    this.note,
    this.margin = EdgeInsets.zero,
  });

  final Ride ride;
  final String? note;
  final EdgeInsets margin;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    return Card(
      margin: margin,
      padding: const EdgeInsets.fromLTRB(16, 14, 16, 16),
      borderRadius: BorderRadius.circular(10),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            l10n.slashCommands,
            style: const TextStyle(fontSize: 13, fontWeight: FontWeight.w600),
          ),
          const SizedBox(height: 10),
          SlashCommandList(commands: ride.menu),
          const SizedBox(height: 10),
          Text(
            note ?? l10n.helpCardHint,
            style: const TextStyle(fontSize: 11.5),
          ),
        ],
      ),
    );
  }
}
