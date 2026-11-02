import 'package:fluent_ui/fluent_ui.dart';
import 'package:go_router/go_router.dart';

import '../app/router.dart';
import '../app_state.dart';
import '../l10n/l10n.dart';
import '../ui/reference_images.dart';
import 'form_page.dart';
import 'story_logs_panel.dart';

/// One Narrator save: its cast and its logs, and the way back into its
/// conversation. The script stays with the Story.
class SavePage extends StatefulWidget {
  const SavePage({
    super.key,
    required this.ride,
    required this.storyId,
    required this.narratorId,
  });

  final Ride ride;
  final String storyId;
  final String narratorId;

  @override
  State<SavePage> createState() => _SavePageState();
}

class _SavePageState extends State<SavePage> {
  String _tab = 'cast';

  Ride get ride => widget.ride;

  Map<String, dynamic>? get _save => ride.recordOf(widget.narratorId);

  void _leave() {
    if (context.canPop()) {
      context.pop();
    } else {
      context.go('/');
    }
  }

  void _play() {
    ride.select(widget.narratorId);
    context.go('/');
  }

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final save = _save;
    if (save == null) {
      return FormPage(
        title: l10n.save,
        onBack: _leave,
        child: Padding(
          padding: const EdgeInsets.only(top: 24),
          child: Center(
            child: Text(
              l10n.failureUnknownNarrator,
              style: TextStyle(
                fontSize: 13,
                color: FluentTheme.of(context).resources.textFillColorSecondary,
              ),
            ),
          ),
        ),
      );
    }
    final name = '${save['name'] ?? ''}'.trim();
    return FormPage(
      title: name.isEmpty ? l10n.save : name,
      onBack: _leave,
      child: FormSection(
        title: name.isEmpty ? l10n.save : name,
        description: l10n.saveBlurb,
        children: [
          SizedBox(
            height: 38,
            child: FilledButton(
              onPressed: _play,
              child: Row(
                mainAxisAlignment: MainAxisAlignment.center,
                children: [
                  const Icon(FluentIcons.play, size: 13),
                  const SizedBox(width: 8),
                  Text(l10n.continuePlaying),
                ],
              ),
            ),
          ),
          FormTabs(
            tab: _tab,
            onChanged: (tab) => setState(() => _tab = tab),
            tabs: [('cast', l10n.castTab), ('logs', l10n.logsTab)],
          ),
          if (_tab == 'cast')
            FormEntry(
              label: l10n.cast,
              note: l10n.castHint,
              section: true,
              child: _castList(context, save),
            )
          else
            StoryLogsPanel(
              key: ValueKey('logs:${widget.narratorId}'),
              ride: ride,
              narratorId: widget.narratorId,
            ),
        ],
      ),
    );
  }

  /// The save's cast as the daemon lists it, newest state first.
  Widget _castList(BuildContext context, Map<String, dynamic> save) {
    final l10n = context.l10n;
    final theme = FluentTheme.of(context);
    final category = theme.resources.textFillColorSecondary;
    final cards = ((save['characters'] as List?) ?? const [])
        .whereType<Map>()
        .map((card) => card.cast<String, dynamic>())
        .toList();
    if (cards.isEmpty) {
      return Text(
        l10n.noCastYet,
        style: TextStyle(fontSize: 13, color: category),
      );
    }
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        for (final card in cards)
          ListTile(
            key: ValueKey('${card['id']}'),
            leading: '${card['avatar'] ?? ''}'.trim().isEmpty
                ? null
                : MediaAvatar(
                    ride: ride,
                    owner: widget.narratorId,
                    url: '${card['avatar']}',
                  ),
            title: Text(
              '${card['name'] ?? card['id']}',
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: const TextStyle(fontSize: 13),
            ),
            subtitle: '${card['persona'] ?? ''}'.trim().isEmpty
                ? null
                : Text(
                    '${card['persona']}'.trim(),
                    style: TextStyle(
                      fontSize: 11.5,
                      height: 1.45,
                      color: category,
                    ),
                  ),
            contentPadding: const EdgeInsets.only(right: 8, top: 6, bottom: 6),
            margin: EdgeInsets.zero,
            onPressed: () => context.go(
              characterDetailPath(
                widget.storyId,
                widget.narratorId,
                '${card['id']}',
              ),
            ),
          ),
      ],
    );
  }
}
