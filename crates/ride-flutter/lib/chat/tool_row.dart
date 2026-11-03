import 'package:fluent_ui/fluent_ui.dart';

import '../forms/story_logs_panel.dart' show kindLabel;
import '../l10n/l10n.dart';
import '../src/rust/api.dart' as rust;
import '../theme.dart';
import '../ui/disclosure.dart';
import '../ui/elapsed_time.dart';
import '../ui/panel.dart';

/// One tool call as the transcript draws it: an icon, what the call did, and
/// the single line that says who or what it concerned. The view names the
/// verb, the category, the line and the arguments; this draws them, and
/// keeps only the icon and the words for each verb.
class ToolRow extends StatelessWidget {
  const ToolRow({
    super.key,
    required this.part,
    required this.open,
    required this.onToggle,
  });

  final rust.PartView part;
  final bool open;
  final VoidCallback onToggle;

  bool get _failed => part.failed();
  bool get _running => part.running();
  bool get _unfinished => part.unfinished();
  bool get _story => part.category() == 'story';
  bool get _prose =>
      _story || part.category() == 'prose' || part.category() == 'mcp';

  @override
  Widget build(BuildContext context) {
    final theme = FluentTheme.of(context);
    final muted = theme.resources.textFillColorSecondary;
    final critical = theme.resources.systemFillColorCritical;
    final name = part.name() ?? '';
    final (label, icon) = _label(context, part.verb(), _running);
    final shownLabel = _failed ? context.l10n.toolFailed : label;
    final text = _line(context);
    final textView = Text(
      text,
      maxLines: 1,
      overflow: TextOverflow.ellipsis,
      style: _prose
          ? TextStyle(fontSize: 12.5, color: muted)
          : _mono.copyWith(fontSize: 11.5, color: muted),
    );
    final images = part.referenceImages();
    final elapsed = part.elapsedMs();
    final since = DateTime.tryParse(part.since() ?? '');
    final disclosure = Disclosure(
      open: open,
      onToggle: onToggle,
      header: [
        _leading(icon, _failed ? critical : muted),
        const SizedBox(width: 8),
        Text(
          shownLabel ?? name,
          style: shownLabel == null
              ? _mono.copyWith(
                  fontSize: 12,
                  fontWeight: FontWeight.w600,
                  color: _failed ? critical : muted,
                )
              : TextStyle(
                  fontSize: 12.5,
                  fontWeight: FontWeight.w600,
                  color: _failed ? critical : null,
                ),
        ),
        if (text.isNotEmpty) ...[
          const SizedBox(width: 8),
          Expanded(
            child: part.verb() == 'persona-read' ||
                    part.verb() == 'persona-update'
                ? Tooltip(message: text, child: textView)
                : textView,
          ),
        ],
        if (images > 0) ...[
          const SizedBox(width: 8),
          Icon(FluentIcons.photo2, size: 11, color: muted),
          const SizedBox(width: 3),
          Text(
            context.l10n.toolReferenceImages(images),
            style: TextStyle(fontSize: 11, color: muted),
          ),
        ],
        if (elapsed != null) ...[
          const SizedBox(width: 8),
          ElapsedTime(ms: elapsed, running: part.running(), since: since),
        ],
        if (_unfinished) ...[
          const SizedBox(width: 8),
          Text(
            context.l10n.toolUnfinished,
            style: TextStyle(fontSize: 11, color: muted),
          ),
        ],
      ],
      body: open ? _details(context) : null,
    );
    // A running call's last lines show what it is doing now; opened, the row
    // shows the whole of it, so the tail would only repeat the panel.
    final printed = open ? '' : _tail(_running ? part.output() ?? '' : '');
    if (printed.isEmpty) return disclosure;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        disclosure,
        Padding(
          padding: const EdgeInsets.only(left: 20, top: 2),
          child: Text(
            printed,
            maxLines: 3,
            overflow: TextOverflow.ellipsis,
            style: _mono.copyWith(fontSize: 11, color: muted),
          ),
        ),
      ],
    );
  }

  /// How the call was made, and what it printed or answered: the account the
  /// row's one line keeps only a trace of.
  Widget _details(BuildContext context) {
    final l10n = context.l10n;
    final theme = FluentTheme.of(context);
    final sections = <Widget>[];
    final arguments = part.arguments() ?? '';
    if (arguments.isNotEmpty) {
      sections.add(
        _section(theme, l10n.toolArguments, _panel(theme, arguments)),
      );
    }
    final stdout = (part.output() ?? '').trimRight();
    final stderr = (part.stderr() ?? '').trimRight();
    if (stdout.isNotEmpty) {
      sections.add(_section(theme, l10n.toolOutput, _panel(theme, stdout)));
    }
    if (stderr.isNotEmpty) {
      sections.add(
        _section(
          theme,
          l10n.toolStderr,
          _panel(theme, stderr, color: theme.resources.systemFillColorCritical),
        ),
      );
    }
    final exit = part.exitCode();
    if (part.cut() || exit != null) {
      final state = part.cut() ? l10n.toolTimedOut : l10n.toolExitCode(exit!);
      sections.add(
        Text(
          state,
          style: TextStyle(
            fontSize: 11,
            color: exit != null && exit != 0
                ? theme.resources.systemFillColorCritical
                : theme.resources.textFillColorSecondary,
          ),
        ),
      );
    }
    if (sections.isEmpty) return const SizedBox.shrink();
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 8,
      children: sections,
    );
  }

  /// The call's one line: a story tool reads as its kind and title, a search
  /// as its pattern and path, anything else as what it concerned.
  String _line(BuildContext context) {
    final target = part.target() ?? '';
    final location = part.location() ?? '';
    if (_story) {
      final tag = part.tag() ?? '';
      final kind = tag.isEmpty ? '' : kindLabel(context.l10n, tag);
      return [
        if (kind.isNotEmpty) kind,
        if (target.isNotEmpty) target,
      ].join(' · ');
    }
    if (target.isNotEmpty && location.isNotEmpty) {
      return context.l10n.toolTargetInLocation(target, location);
    }
    return target.isNotEmpty ? target : location;
  }

  Widget _section(FluentThemeData theme, String label, Widget body) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Text(
          label,
          style: TextStyle(
            fontSize: 11,
            color: theme.resources.textFillColorSecondary,
          ),
        ),
        const SizedBox(height: 4),
        body,
      ],
    );
  }

  Widget _panel(FluentThemeData theme, String text, {Color? color}) {
    return Panel(
      child: SelectableText(
        text,
        style: _mono.copyWith(fontSize: 12, height: 1.45, color: color),
      ),
    );
  }

  Widget _leading(IconData icon, Color color) {
    if (!_running) return Icon(icon, size: 14, color: color);
    return SizedBox(
      width: 14,
      height: 14,
      child: ProgressRing(strokeWidth: 1.5, activeColor: color),
    );
  }

  /// What the call reads as while it runs and once it is done. The verb is
  /// the view's; the words and the icon are this screen's.
  (String?, IconData) _label(
    BuildContext context,
    String? verb,
    bool running,
  ) {
    final l10n = context.l10n;
    return switch (verb) {
      'cast-add' => (
        running ? l10n.toolCastAdding : l10n.toolCastAdded,
        FluentIcons.contact,
      ),
      'cast-remove' => (
        running ? l10n.toolCastRemoving : l10n.toolCastRemoved,
        FluentIcons.contact,
      ),
      'cast-update' => (
        running ? l10n.toolCastUpdating : l10n.toolCastUpdated,
        FluentIcons.contact,
      ),
      'log-add' => (
        running ? l10n.toolLogAdding : l10n.toolLogAdded,
        FluentIcons.history,
      ),
      'mcp' => (
        running ? l10n.toolMcpRunning : l10n.toolMcp,
        FluentIcons.plug,
      ),
      'run' => (
        running ? l10n.toolCommandRunning : l10n.toolCommand,
        FluentIcons.command_prompt,
      ),
      'read' => (
        running ? l10n.toolFileReading : l10n.toolReadFile,
        FluentIcons.open_file,
      ),
      'write' => (
        running ? l10n.toolFileWriting : l10n.toolWriteFile,
        FluentIcons.save,
      ),
      'edit' => (
        running ? l10n.toolFileEditing : l10n.toolEditFile,
        FluentIcons.edit,
      ),
      'search' => (
        running ? l10n.toolFilesSearching : l10n.toolSearchFiles,
        FluentIcons.search,
      ),
      'web-search' => (
        running ? l10n.toolWebSearching : l10n.toolWebSearch,
        FluentIcons.globe,
      ),
      'fetch' => (
        running ? l10n.toolWebReading : l10n.toolReadWeb,
        FluentIcons.globe,
      ),
      'delegate' => (
        running ? l10n.toolAgentDelegating : l10n.toolAgent,
        FluentIcons.robot,
      ),
      'list-agents' => (
        running ? l10n.toolAgentsListing : l10n.toolAgentsListed,
        FluentIcons.people,
      ),
      'logs' => (
        running ? l10n.toolLogsReading : l10n.toolLogsRead,
        FluentIcons.history,
      ),
      'instructions' => (
        running ? l10n.toolInstructionsReading : l10n.toolInstructionsRead,
        FluentIcons.script,
      ),
      'anchors-list' => (
        running ? l10n.toolAnchorsListing : l10n.toolAnchorsList,
        FluentIcons.pin,
      ),
      'anchors-set' => (
        running ? l10n.toolAnchorsSetting : l10n.toolAnchorsSet,
        FluentIcons.pin,
      ),
      'anchors-delete' => (
        running ? l10n.toolAnchorsDeleting : l10n.toolAnchorsDelete,
        FluentIcons.pin,
      ),
      'script-read' => (
        running ? l10n.toolScriptReading : l10n.toolScriptRead,
        FluentIcons.script,
      ),
      'script-publish' => (
        running ? l10n.toolStoryPublishing : l10n.toolStoryPublished,
        FluentIcons.completed,
      ),
      'script-update' => (
        running ? l10n.toolScriptUpdating : l10n.toolScriptUpdated,
        FluentIcons.script,
      ),
      'reference' => (
        running ? l10n.toolReferenceViewing : l10n.toolReferenceViewed,
        FluentIcons.picture,
      ),
      'media-update' => (
        running ? l10n.toolMediaUpdating : l10n.toolMediaUpdated,
        FluentIcons.media,
      ),
      'media-read' => (
        running ? l10n.toolMediaReading : l10n.toolMediaRead,
        FluentIcons.media,
      ),
      'persona-update' => (
        running ? l10n.toolPersonaUpdating : l10n.toolPersonaUpdated,
        FluentIcons.contact,
      ),
      'persona-read' => (
        running ? l10n.toolPersonaReading : l10n.toolPersonaRead,
        FluentIcons.contact,
      ),
      'memory-read' => (
        running ? l10n.toolMemoryReading : l10n.toolMemoryRead,
        FluentIcons.library,
      ),
      'memory-update' => (
        running ? l10n.toolMemoryUpdating : l10n.toolMemoryUpdated,
        FluentIcons.library,
      ),
      'cast-list' => (
        running ? l10n.toolCastListing : l10n.toolCastList,
        FluentIcons.contact_list,
      ),
      'sources-set' => (
        running ? l10n.toolSourcesUpdating : l10n.toolSourcesUpdated,
        FluentIcons.plug,
      ),
      'sources-remove' => (
        running ? l10n.toolSourcesRemoving : l10n.toolSourcesRemoved,
        FluentIcons.plug,
      ),
      'sources-read' => (
        running ? l10n.toolSourcesReading : l10n.toolSourcesRead,
        FluentIcons.plug,
      ),
      'archive' => (
        running ? l10n.toolStoryArchiving : l10n.toolStoryArchived,
        FluentIcons.archive,
      ),
      _ => (null, FluentIcons.repair),
    };
  }
}

const _mono = mono;

/// The last lines of what a tool printed: what it is doing now.
String _tail(String text) {
  final lines = text.trimRight().split('\n');
  if (lines.length <= 3) return lines.join('\n');
  return lines.sublist(lines.length - 3).join('\n');
}
