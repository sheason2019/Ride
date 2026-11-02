import 'package:fluent_ui/fluent_ui.dart';
import 'package:go_router/go_router.dart';

import '../app_state.dart';
import '../errors.dart';
import '../l10n/l10n.dart';
import '../ui/bundle_files.dart';
import '../ui/confirm.dart';
import '../ui/context_menu.dart';
import '../ui/model_summary.dart';
import '../ui/panel.dart';
import '../ui/reference_images.dart';
import '../ui/time_label.dart';
import 'form_page.dart';

/// A Story archive: its immutable script and the Narrator saves that play it.
/// Each save holds its own cast and logs; opening one plays it, and the
/// Narrator's header holds the way to those details. A new save starts a
/// fresh Narrator.
class StoryProfilePage extends StatefulWidget {
  const StoryProfilePage({
    super.key,
    required this.ride,
    required this.storyId,
  });

  final Ride ride;
  final String storyId;

  @override
  State<StoryProfilePage> createState() => _StoryProfilePageState();
}

class _StoryProfilePageState extends State<StoryProfilePage> {
  String _tab = 'saves';
  String? _error;
  bool _starting = false;

  Ride get ride => widget.ride;

  Map<String, dynamic>? get _story => ride.storyOf(widget.storyId);

  List<String> get _modelNames => modelNames(ride.models);

  Future<void> _newSave() async {
    if (_starting) return;
    final l10n = context.l10n;
    final model = await showDialog<String>(
      context: context,
      barrierDismissible: true,
      builder: (context) => _NewSaveDialog(models: _modelNames),
    );
    if (model == null || !mounted) return;

    setState(() {
      _starting = true;
      _error = null;
    });
    try {
      // One move: the domain creates the save, starts the Story, and takes
      // the save back if the start cannot be sent.
      final reply = await ride.send({
        'type': 'start_save',
        'story': widget.storyId,
        if (model.isNotEmpty) 'model': model,
      });
      final id = '${reply['id'] ?? ''}';
      if (id.isEmpty || id == 'null') {
        throw StateError(l10n.saveUnnamed);
      }
      if (!mounted) return;
      ride.select(id);
      context.go('/');
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _starting = false;
        _error = errorText(context, e);
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final story = _story;
    if (story == null) {
      return FormPage(
        title: l10n.storyProfile,
        child: Padding(
          padding: const EdgeInsets.only(top: 24),
          child: Center(
            child: Text(
              l10n.failureUnknownStory,
              style: TextStyle(
                fontSize: 13,
                color: FluentTheme.of(context).resources.textFillColorSecondary,
              ),
            ),
          ),
        ),
      );
    }
    final title = '${story['name'] ?? ''}'.trim();
    final shownTitle = title.isEmpty ? l10n.storyProfile : title;
    return FormPage(
      title: shownTitle,
      actions: [
        exportBundleButton(
          tooltip: l10n.exportStory,
          onPressed: () =>
              exportStoryBundle(context, ride, widget.storyId, shownTitle),
        ),
      ],
      child: FormSection(
        title: shownTitle,
        description: l10n.storyBlurb,
        error: _error,
        children: [
          FormTabs(
            tab: _tab,
            onChanged: (tab) => setState(() => _tab = tab),
            tabs: [('saves', l10n.savesTab), ('script', l10n.scriptTab)],
          ),
          if (_tab == 'script')
            FormEntry(
              label: l10n.storyDescription,
              note: l10n.scriptFixedNote,
              section: true,
              child: _scriptView(context, story),
            )
          else
            FormEntry(
              label: l10n.savesTab,
              note: l10n.savesHint,
              section: true,
              child: _savesList(context),
            ),
        ],
      ),
    );
  }

  Widget _scriptView(BuildContext context, Map<String, dynamic> story) {
    final l10n = context.l10n;
    final theme = FluentTheme.of(context);
    final text = '${story['description'] ?? ''}'.trim();
    final references = ((story['attachments'] as List?) ?? const [])
        .whereType<String>()
        .toList();
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Panel(
          minHeight: 260,
          radius: 5,
          borderColor: theme.resources.controlStrokeColorDefault,
          padding: const EdgeInsets.all(10),
          child: SelectableText(
            text.isEmpty ? l10n.noScriptYet : text,
            style: TextStyle(
              fontSize: 13,
              height: 1.5,
              color: text.isEmpty
                  ? theme.resources.textFillColorSecondary
                  : theme.resources.textFillColorPrimary,
            ),
          ),
        ),
        if (references.isNotEmpty) ...[
          const SizedBox(height: 14),
          Text(
            l10n.referenceImages,
            style: TextStyle(
              fontSize: 12,
              color: theme.resources.textFillColorSecondary,
            ),
          ),
          const SizedBox(height: 6),
          ReferenceImages(ride: ride, owner: widget.storyId, urls: references),
        ],
      ],
    );
  }

  Widget _savesList(BuildContext context) {
    final l10n = context.l10n;
    final theme = FluentTheme.of(context);
    final muted = theme.resources.textFillColorSecondary;
    final saves = ride.narratorsOf(widget.storyId);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        SizedBox(
          height: 38,
          child: FilledButton(
            onPressed: _starting ? null : _newSave,
            child: _starting
                ? const SizedBox(
                    width: 16,
                    height: 16,
                    child: ProgressRing(strokeWidth: 2),
                  )
                : Row(
                    mainAxisAlignment: MainAxisAlignment.center,
                    children: [
                      const Icon(FluentIcons.add, size: 13),
                      const SizedBox(width: 8),
                      Text(l10n.newSave),
                    ],
                  ),
          ),
        ),
        const SizedBox(height: 12),
        if (saves.isEmpty)
          Padding(
            padding: const EdgeInsets.symmetric(vertical: 8),
            child: Text(
              l10n.noSavesYet,
              style: TextStyle(fontSize: 13, color: muted),
            ),
          )
        else
          for (final save in saves)
            _SaveTile(
              key: ValueKey('save:${save['id']}'),
              title: _saveTitle(l10n, save),
              subtitle: '${save['model'] ?? ''}'.trim().isEmpty
                  ? null
                  : '${save['model']}'.trim(),
              onOpen: () {
                widget.ride.select('${save['id']}');
                context.go('/');
              },
              onDelete: () => _deleteSave(context, save),
            ),
      ],
    );
  }

  String _saveTitle(AppLocalizations l10n, Map<String, dynamic> save) {
    final when = _saveTime(save);
    return when.isEmpty ? l10n.save : '${l10n.save} · $when';
  }

  Future<void> _deleteSave(
    BuildContext context,
    Map<String, dynamic> save,
  ) async {
    final l10n = context.l10n;
    final id = '${save['id']}';
    final sure = await confirmAction(
      context,
      title: l10n.deleteSaveTitle,
      body: l10n.deleteSaveBody,
    );
    if (!sure || !mounted) return;
    try {
      await ride.send({'type': 'delete_narrator', 'id': id});
    } catch (e) {
      if (!mounted) return;
      setState(() => _error = errorText(context, e));
      return;
    }
    if (mounted) setState(() => _error = null);
  }
}

/// Chooses the model a new Narrator save runs on.
class _NewSaveDialog extends StatefulWidget {
  const _NewSaveDialog({required this.models});

  final List<String> models;

  @override
  State<_NewSaveDialog> createState() => _NewSaveDialogState();
}

class _NewSaveDialogState extends State<_NewSaveDialog> {
  String? _model;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final theme = FluentTheme.of(context);
    final muted = theme.resources.textFillColorSecondary;
    return ContentDialog(
      title: Text(l10n.newSave),
      constraints: const BoxConstraints(minWidth: 280, maxWidth: 440),
      content: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Text(
            l10n.newSaveBody,
            style: TextStyle(fontSize: 13, height: 1.4, color: muted),
          ),
          const SizedBox(height: 12),
          ComboBox<String>(
            value: _model,
            isExpanded: true,
            placeholder: Text(
              widget.models.isEmpty ? l10n.noModelsConfigured : l10n.notChosen,
              style: TextStyle(fontSize: 13, color: muted),
            ),
            items: [
              for (final name in widget.models)
                ComboBoxItem(
                  value: name,
                  child: Text(name, style: const TextStyle(fontSize: 13)),
                ),
            ],
            onChanged: widget.models.isEmpty
                ? null
                : (value) => setState(() => _model = value),
          ),
        ],
      ),
      actions: [
        Button(
          onPressed: () => Navigator.pop(context),
          child: Text(l10n.cancel),
        ),
        FilledButton(
          // No choice runs on the domain's default model.
          onPressed: () => Navigator.pop(context, _model ?? ''),
          child: Text(l10n.newSave),
        ),
      ],
    );
  }
}

/// One save in the story: tap to open its page, right-click or long-press for
/// the delete action.
class _SaveTile extends StatelessWidget {
  const _SaveTile({
    super.key,
    required this.title,
    required this.onOpen,
    required this.onDelete,
    this.subtitle,
  });

  final String title;
  final String? subtitle;
  final VoidCallback onOpen;
  final VoidCallback onDelete;

  @override
  Widget build(BuildContext context) {
    final theme = FluentTheme.of(context);
    return ContextMenuArea(
      menuBuilder: (context, close) => MenuFlyout(
        items: [
          MenuFlyoutItem(
            text: Text(context.l10n.deleteSave),
            leading: const Icon(FluentIcons.delete, size: 12),
            onPressed: () {
              close();
              onDelete();
            },
          ),
        ],
      ),
      child: ListTile(
        leading: const Icon(FluentIcons.save, size: 14),
        title: Text(
          title,
          maxLines: 1,
          overflow: TextOverflow.ellipsis,
          style: const TextStyle(fontSize: 13),
        ),
        subtitle: subtitle == null
            ? null
            : Text(
                subtitle!,
                style: TextStyle(
                  fontSize: 11.5,
                  color: theme.resources.textFillColorSecondary,
                ),
              ),
        contentPadding: const EdgeInsets.only(right: 4, top: 6, bottom: 6),
        margin: EdgeInsets.zero,
        onPressed: onOpen,
      ),
    );
  }
}

String _saveTime(Map<String, dynamic> save) =>
    shortTimeLabel(save['seen_at']);
