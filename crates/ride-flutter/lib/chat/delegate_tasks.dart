import 'package:fluent_ui/fluent_ui.dart';
import 'package:go_router/go_router.dart';

import '../app_state.dart';
import '../errors.dart';
import '../l10n/l10n.dart';
import '../ui/elapsed_time.dart';

/// One row of the background tasks panel: a sub-agent of the conversation on
/// screen that is at work, or one that ended badly and still says so.
class TaskRow {
  const TaskRow({
    required this.id,
    required this.name,
    required this.since,
    required this.failed,
  });

  /// The sub-agent's id: what the row opens.
  final String id;

  /// The sub-agent's name.
  final String name;

  /// When it last did anything; the row shows for how long.
  final DateTime? since;

  /// Whether it stopped broken rather than merely at rest.
  final bool failed;
}

/// The top-level agent [id] belongs to: the one whose conversation the screen
/// is on, however deep the row itself sits.
///
/// A listing carries the sub-agents whose runtime stands open beside the
/// top-level agents, and each of them names its own parent — so the tree is
/// walked up from the row, not assumed to be one level.
String? rootOf(List<Map<String, dynamic>> agents, String id) {
  final parents = <String, String?>{
    for (final agent in agents)
      if (agent['id'] is String)
        agent['id'] as String: agent['parent_id'] as String?,
  };
  var at = id;
  // A parent loop is not a tree this walk should follow forever; the listing
  // it came from bounds it.
  for (var step = 0; step <= parents.length; step++) {
    final parent = parents[at];
    if (parent == null || parent.isEmpty) return at;
    at = parent;
  }
  return null;
}

/// The sub-agents at work under the conversation on screen, oldest first: the
/// ones that still run, and the ones that ended failed and are worth a look.
///
/// At rest is not shown: a sub-agent stays open after its task, so an idle row
/// would sit in the list for as long as the runtime lives, saying nothing.
/// Nor is another conversation's sub-agent: the listing carries every open
/// one, and only this tree's are this screen's business.
List<TaskRow> taskRows(Ride ride, List<Map<String, dynamic>> agents) {
  final selected = ride.selected;
  if (selected == null) return const [];
  final root = rootOf(agents, selected) ?? selected;
  final rows = <TaskRow>[];
  for (final agent in agents) {
    final id = agent['id'];
    final parent = agent['parent_id'];
    if (id is! String || parent is! String) continue;
    if (rootOf(agents, id) != root) continue;
    final failed = '${agent['failed'] ?? ''}'.isNotEmpty;
    if (agent['busy'] != true && !failed) continue;
    rows.add(
      TaskRow(
        id: id,
        name: '${agent['name'] ?? id}',
        since: _since(agent),
        failed: failed,
      ),
    );
  }
  rows.sort((left, right) {
    final a = left.since;
    final b = right.since;
    if (a == null || b == null) return a == null ? 1 : -1;
    return a.compareTo(b);
  });
  return rows;
}

/// When a row last did anything, as a moment; a row that never has none.
DateTime? _since(Map<String, dynamic> agent) {
  final raw = agent['seen_at'];
  if (raw is! String || raw.isEmpty) return null;
  return DateTime.tryParse(raw)?.toLocal();
}

/// The rows the conversation on screen has at work, as the composer's tag
/// counts them and as the panel lists them: one source, so the two cannot
/// disagree.
List<TaskRow> runningTasks(Ride ride) => taskRows(ride, ride.agents);

/// The work the conversation on screen handed off and has not seen end: which
/// sub-agents still run and for how long. A row opens its conversation.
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
            final rows = taskRows(ride, ride.agents);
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
    final line = Row(
      children: [
        Icon(
          row.failed ? FluentIcons.error : FluentIcons.robot,
          size: 12,
          color: muted,
        ),
        const SizedBox(width: 8),
        Expanded(
          child: Text(
            row.name,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: TextStyle(fontSize: 12, color: muted),
          ),
        ),
        if (!row.failed) ...[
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
            running: !row.failed,
            since: row.since,
            style: TextStyle(fontSize: 11, color: muted),
          ),
        ],
        const SizedBox(width: 6),
        Icon(FluentIcons.chevron_right, size: 12, color: muted),
      ],
    );
    return ListTile(
      contentPadding: const EdgeInsets.symmetric(horizontal: 4, vertical: 2),
      margin: EdgeInsets.zero,
      onPressed: _open,
      title: line,
    );
  }

  Future<void> _open() async {
    Navigator.pop(dialog);
    final failure = await ride.openSubAgent(row.id);
    if (!page.mounted) return;
    if (failure != null) {
      await showFailureDialog(page, failure);
      return;
    }
    page.go('/');
  }
}
