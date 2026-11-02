import 'package:fluent_ui/fluent_ui.dart';
import 'package:go_router/go_router.dart';

import '../app/router.dart';
import '../app_state.dart';
import '../errors.dart';
import '../l10n/l10n.dart';
import 'bundle_files.dart';
import 'confirm.dart';
import 'context_menu.dart';
import 'reference_images.dart';
import 'time_label.dart';

class StoryTile extends StatelessWidget {
  const StoryTile({
    super.key,
    required this.ride,
    required this.story,
    required this.closeOnSelect,
  });

  final Ride ride;
  final Map<String, dynamic> story;
  final bool closeOnSelect;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final id = "${story["id"]}";
    final name = "${story["name"] ?? id}";
    final showing = GoRouterState.of(context).pathParameters['storyId'] == id;
    final selected = showing || ride.isPlaying(id);
    return _SidebarTile(
      selected: selected,
      onPressed: () {
        context.go(storyProfilePath(id));
        if (closeOnSelect) ride.hideDrawer();
      },
      menuBuilder: (_, close) => MenuFlyout(
        items: [
          MenuFlyoutItem(
            text: Text(l10n.storyProfile),
            leading: const Icon(FluentIcons.edit, size: 12),
            onPressed: () {
              close();
              ride.hideDrawer();
              context.go(storyProfilePath(id));
            },
          ),
          MenuFlyoutItem(
            text: Text(l10n.exportStory),
            leading: const Icon(FluentIcons.upload, size: 12),
            onPressed: () {
              close();
              ride.hideDrawer();
              exportStoryBundle(context, ride, id, name);
            },
          ),
          MenuFlyoutItem(
            text: Text(l10n.deleteStory),
            leading: const Icon(FluentIcons.delete, size: 12),
            onPressed: () {
              close();
              _deleteStory(context, ride, id, name);
            },
          ),
        ],
      ),
      child: Row(
        children: [
          Expanded(
            child: Text(
              name,
              overflow: TextOverflow.ellipsis,
              style: const TextStyle(fontSize: 13.5, height: 1),
            ),
          ),
        ],
      ),
    );
  }
}

class AgentTile extends StatelessWidget {
  const AgentTile({
    super.key,
    required this.ride,
    required this.agent,
    required this.closeOnSelect,
  });

  final Ride ride;
  final Map<String, dynamic> agent;
  final bool closeOnSelect;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final theme = FluentTheme.of(context);
    final accent = theme.accentColor.defaultBrushFor(theme.brightness);
    final id = '${agent['id']}';
    final name = '${agent['name'] ?? id}';
    final busy = ride.busyOf(id);
    final failed = '${agent['failed'] ?? ''}';
    final interrupted = agent['interrupted'] == true;
    final waiting = id == ride.selected
        ? ride.waiting != null
        : agent['question'] == true;
    final description = '${agent['description'] ?? ''}'.trim();
    final avatar = '${agent['avatar'] ?? ''}'.trim();
    final muted = theme.resources.textFillColorSecondary;
    final when = conversationTimeLabel(context, Ride.seenAt(agent));
    return _SidebarTile(
      selected: ride.selected == id,
      leading: IgnorePointer(
        child: MediaThumb(
          ride: ride,
          owner: id,
          url: avatar,
          size: _avatarSize,
          radius: _avatarRadius,
          placeholderIcon: FluentIcons.contact,
          preview: false,
        ),
      ),
      onPressed: () {
        context.go('/');
        ride.select(id);
        if (closeOnSelect) ride.hideDrawer();
      },
      menuBuilder: (_, close) => MenuFlyout(
        items: [
          MenuFlyoutItem(
            text: Text(l10n.agentSelf),
            leading: const Icon(FluentIcons.contact, size: 12),
            onPressed: () {
              close();
              ride.hideDrawer();
              context.go(selfPath(id));
            },
          ),
          MenuFlyoutItem(
            text: Text(l10n.exportAgent),
            leading: const Icon(FluentIcons.upload, size: 12),
            onPressed: () {
              close();
              ride.hideDrawer();
                exportAgentBundle(context, ride, id, name);
              },
            ),
          MenuFlyoutItem(
            text: Text(l10n.deleteAgent),
            leading: const Icon(FluentIcons.delete, size: 12),
            onPressed: () {
              close();
              _deleteAgent(context, ride, id, name);
            },
          ),
        ],
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              if (busy) ...[
                const SizedBox(
                  width: 13,
                  height: 13,
                  child: ProgressRing(strokeWidth: 2),
                ),
                const SizedBox(width: 7),
              ] else if (failed.isNotEmpty) ...[
                const Icon(FluentIcons.error, size: 12),
                const SizedBox(width: 7),
              ] else if (interrupted) ...[
                const Icon(FluentIcons.circle_pause, size: 12),
                const SizedBox(width: 7),
              ],
              Expanded(
                child: Text(
                  name,
                  overflow: TextOverflow.ellipsis,
                  style: const TextStyle(fontSize: 13.5, height: 1),
                ),
              ),
              if (waiting) ...[
                const SizedBox(width: 6),
                Tooltip(
                  message: l10n.waitingForAnswer,
                  child: Icon(
                    FluentIcons.status_circle_question_mark,
                    size: 12,
                    color: accent,
                  ),
                ),
              ],
              if (when.isNotEmpty) ...[
                const SizedBox(width: 8),
                Text(when, style: TextStyle(fontSize: 11.5, color: muted)),
              ],
            ],
          ),
          if (description.isNotEmpty)
            Padding(
              padding: const EdgeInsets.only(top: 2),
              child: Text(
                description,
                maxLines: 2,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(fontSize: 11.5, height: 1.4, color: muted),
              ),
            ),
        ],
      ),
    );
  }
}

/// The size of an agent's avatar in the list: a row is read by its face
/// first.
const _avatarSize = 48.0;
const _avatarRadius = 8.0;

Future<void> _deleteStory(
  BuildContext context,
  Ride ride,
  String id,
  String name,
) async {
  final l10n = context.l10n;
  final sure = await confirmAction(
    context,
    title: l10n.deleteStoryTitle(name),
    body: l10n.deleteStoryBody,
  );
  if (!sure || !context.mounted) return;
  final router = GoRouter.of(context);
  final location = GoRouterState.of(context).matchedLocation;
  try {
    await ride.send({'type': 'delete_story', 'id': id});
  } catch (e) {
    if (context.mounted) await showFailureDialog(context, e);
    return;
  }
  if (location.startsWith('/stories/$id')) router.go('/');
}

Future<void> _deleteAgent(
  BuildContext context,
  Ride ride,
  String id,
  String name,
) async {
  final l10n = context.l10n;
  final sure = await confirmAction(
    context,
    title: l10n.deleteAgentTitle(name),
    body: l10n.deleteAgentBody,
  );
  if (!sure) return;
  try {
    await ride.send({'type': 'delete_agent', 'id': id});
  } catch (e) {
    if (context.mounted) await showFailureDialog(context, e);
    return;
  }
}

class _SidebarTile extends StatelessWidget {
  const _SidebarTile({
    required this.onPressed,
    required this.child,
    this.selected = false,
    this.leading,
    this.menuBuilder,
  });

  final VoidCallback onPressed;
  final Widget child;
  final bool selected;
  final Widget? leading;
  final ContextMenuBuilder? menuBuilder;

  @override
  Widget build(BuildContext context) {
    final settingsShown = GoRouterState.of(context).uri.path == '/settings';
    Widget tile = ListTile.selectable(
      selected: selected && !settingsShown,
      onPressed: onPressed,
      cursor: SystemMouseCursors.click,
      shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(9)),
      contentPadding: const EdgeInsetsDirectional.only(
        start: 0,
        end: 8,
        top: 8,
        bottom: 8,
      ),
      margin: const EdgeInsets.only(bottom: 8),
      leading: leading == null
          ? null
          : SizedBox(
              width: _avatarSize,
              height: _avatarSize,
              child: Center(child: leading),
            ),
      title: child,
    );
    if (menuBuilder case final menuBuilder?) {
      tile = ContextMenuArea(menuBuilder: menuBuilder, child: tile);
    }
    return tile;
  }
}
