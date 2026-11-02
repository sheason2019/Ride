import 'package:fluent_ui/fluent_ui.dart';

import '../app_state.dart';
import '../l10n/l10n.dart';
import '../theme.dart';
import '../ui/control_label.dart';

String _itemText(AppLocalizations l10n, Map<String, dynamic> item) {
  if (item['kind'] == 'control') {
    return controlLabel(l10n, '${item['action'] ?? ''}');
  }
  return '${item['text'] ?? ''}';
}

/// The inbox: what the agent has been asked and has not yet taken in, a line
/// each, the newest last and the earliest folded away. The lines are the
/// document's — a message just sent is one of them from the moment it left
/// the composer, and what the daemon takes in takes the line with it.
class Inbox extends StatelessWidget {
  const Inbox({super.key, required this.ride});

  final Ride ride;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final theme = FluentTheme.of(context);
    final muted = theme.resources.textFillColorSecondary;
    // The newest are the ones in reach; the earliest fold away.
    final earlier = ride.inbox.length > 3 ? ride.inbox.length - 3 : 0;
    return Column(
      mainAxisSize: MainAxisSize.min,
      children: [
        lineDivider,
        readingColumn(
          child: Padding(
            padding: const EdgeInsets.only(top: 8),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Row(
                  children: [
                    Text(
                      l10n.inboxTitle(ride.inbox.length),
                      style: TextStyle(
                        fontSize: 13,
                        fontWeight: FontWeight.w600,
                        color: theme.accentColor.defaultBrushFor(
                          theme.brightness,
                        ),
                      ),
                    ),
                    const SizedBox(width: 10),
                    Text(
                      l10n.inboxHint,
                      style: TextStyle(fontSize: 11.5, color: muted),
                    ),
                  ],
                ),
                if (earlier > 0)
                  Text(
                    l10n.inboxEarlier(earlier),
                    style: TextStyle(fontSize: 13, color: muted),
                  ),
                for (final item in ride.inbox.skip(earlier))
                  Text(
                    '· ${_itemText(l10n, item)}',
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(fontSize: 13, color: muted),
                  ),
              ],
            ),
          ),
        ),
      ],
    );
  }
}
