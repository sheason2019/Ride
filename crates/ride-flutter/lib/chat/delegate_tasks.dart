import 'package:fluent_ui/fluent_ui.dart';
import 'package:go_router/go_router.dart';

import '../app_state.dart';
import '../errors.dart';
import '../l10n/l10n.dart';
import '../theme.dart';
import '../ui/elapsed_time.dart';

/// One row of the background tasks panel: a sub-agent that still runs, or a
/// bare command that does. An agent stands for every call it still holds.
class TaskRow {
  const TaskRow({
    required this.id,
    required this.label,
    required this.kind,
    required this.since,
    this.agent,
  });

  /// The call the row came from: an agent's oldest running call.
  final String id;

  /// The sub-agent the row stands for, or none for a bare command.
  final String? agent;

  /// The agent's name, or the command's text.
  final String label;

  /// `bash` for a command, `sub_agent` for a delegation.
  final String kind;

  /// When the row's oldest running call began; the row shows for how long.
  final DateTime? since;
}

/// The panel's rows out of the live tasks, one per sub-agent that still has
/// a call running: its clock starts at the oldest of them, and how many
/// calls it holds stays its own business. Calls without an agent keep a row
/// of their own. Rows come in the order the tasks first name them, so the
/// oldest leads.
List<TaskRow> taskRows(List<Map<String, dynamic>> tasks) {
  final firstSeen = <String, int>{};
  final starts = <String, DateTime?>{};
  final bare = <int, TaskRow>{};
  for (var i = 0; i < tasks.length; i++) {
    final task = tasks[i];
    final since = DateTime.tryParse('${task['since'] ?? ''}')?.toLocal();
    final agent = task['agent'];
    if (agent is String && agent.isNotEmpty) {
      if (!firstSeen.containsKey(agent)) {
        firstSeen[agent] = i;
        starts[agent] = since;
      } else {
        final start = starts[agent];
        if (start == null || (since != null && since.isBefore(start))) {
          starts[agent] = since;
        }
      }
    } else {
      bare[i] = TaskRow(
        id: '${task['id'] ?? i}',
        label: '${task['label'] ?? ''}',
        kind: '${task['kind'] ?? ''}',
        since: since,
      );
    }
  }
  final rows = <MapEntry<int, TaskRow>>[
    for (final agent in firstSeen.keys)
      MapEntry(
        firstSeen[agent]!,
        TaskRow(
          id: '${tasks[firstSeen[agent]!]['id'] ?? agent}',
          agent: agent,
          label: agent,
          kind: 'sub_agent',
          since: starts[agent],
        ),
      ),
    ...bare.entries,
  ]..sort((a, b) => a.key.compareTo(b.key));
  return [for (final row in rows) row.value];
}

/// The work the selected agent handed off, in a dialog: which sub-agents
/// still run and for how long. A sub-agent's row opens its conversation.
Future<void> showBackgroundTasks(BuildContext pageContext, Ride ride) {
  final l10n = pageContext.l10n;
  return showDialog<void>(
    context: pageContext,
    builder: (dialogContext) => ContentDialog(
      title: Text(l10n.backgroundTasksTitle),
      content: SizedBox(
        width: 440,
        child: AnimatedBuilder(
          animation: ride,
          builder: (context, _) {
            final rows = taskRows(ride.tasks);
            if (rows.isEmpty) {
              return Text(
                l10n.backgroundTasksEmpty,
                style: const TextStyle(fontSize: 12.5),
              );
            }
            return Column(
              mainAxisSize: MainAxisSize.min,
              children: [
                for (final row in rows)
                  _TaskLine(
                    key: ValueKey('task:${row.id}'),
                    ride: ride,
                    row: row,
                    page: pageContext,
                    dialog: dialogContext,
                  ),
              ],
            );
          },
        ),
      ),
      actions: [
        Button(
          onPressed: () => Navigator.pop(dialogContext),
          child: Text(l10n.close),
        ),
      ],
    ),
  );
}

class _TaskLine extends StatelessWidget {
  const _TaskLine({
    super.key,
    required this.ride,
    required this.row,
    required this.page,
    required this.dialog,
  });

  final Ride ride;
  final TaskRow row;

  /// The screen the dialog stands over, and the dialog itself.
  final BuildContext page;
  final BuildContext dialog;

  @override
  Widget build(BuildContext context) {
    final muted = FluentTheme.of(context).resources.textFillColorSecondary;
    final open = row.agent != null;
    final line = Row(
      children: [
        Icon(
          row.kind == 'sub_agent'
              ? FluentIcons.robot
              : FluentIcons.command_prompt,
          size: 12,
          color: muted,
        ),
        const SizedBox(width: 8),
        Expanded(
          child: Text(
            row.label,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: row.kind == 'bash'
                ? mono.copyWith(fontSize: 11, color: muted)
                : TextStyle(fontSize: 12, color: muted),
          ),
        ),
        if (open) ...[
          const SizedBox(width: 8),
          SizedBox(
            width: 12,
            height: 12,
            child: ProgressRing(strokeWidth: 1.5, activeColor: muted),
          ),
        ],
        if (row.since != null) ...[
          const SizedBox(width: 8),
          ElapsedTime(
            ms: 0,
            running: true,
            since: row.since,
            style: TextStyle(fontSize: 11, color: muted),
          ),
        ],
        if (open) ...[
          const SizedBox(width: 6),
          Icon(FluentIcons.chevron_right, size: 12, color: muted),
        ],
      ],
    );
    return ListTile(
      contentPadding: const EdgeInsets.symmetric(horizontal: 4, vertical: 2),
      margin: EdgeInsets.zero,
      onPressed: open ? () => _open(row.agent!) : null,
      title: line,
    );
  }

  Future<void> _open(String agent) async {
    Navigator.pop(dialog);
    final failure = await ride.openSubAgent(agent);
    if (!page.mounted) return;
    if (failure != null) {
      await showFailureDialog(page, failure);
      return;
    }
    page.go('/');
  }
}
