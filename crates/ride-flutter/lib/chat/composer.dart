import 'dart:async';

import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter/foundation.dart'
    show TargetPlatform, defaultTargetPlatform;
import 'package:flutter/services.dart';
import 'package:go_router/go_router.dart';

import '../app_state.dart';
import '../errors.dart';
import '../l10n/l10n.dart';
import '../theme.dart';
import '../ui/effort.dart';
import '../ui/model_summary.dart';
import 'attachment.dart';
import 'delegate_tasks.dart';

class Composer extends StatefulWidget {
  const Composer({
    super.key,
    required this.ride,
    required this.text,
    required this.focus,
    required this.busy,
    required this.attachments,
    required this.onAttach,
    this.onPasteImages,
    required this.onRemove,
    required this.onSubmit,
    required this.onComplete,
    required this.onTakeBack,
    required this.onInterrupt,
    this.placeholder,
    this.model,
    this.onModel,
    this.effort,
    this.onEffort,
    this.footer,
  });

  final Ride ride;
  final TextEditingController text;
  final FocusNode focus;
  final bool busy;
  final List<Attachment> attachments;
  final Future<void> Function() onAttach;

  /// Adds the images the clipboard holds, when there are any. The key event
  /// still goes on, so pasted text keeps working.
  final Future<void> Function()? onPasteImages;
  final void Function(int index) onRemove;
  final Future<void> Function() onSubmit;
  final void Function(String usage) onComplete;
  final Future<void> Function() onTakeBack;
  final VoidCallback onInterrupt;
  final String? placeholder;

  /// A model chosen outside any agent: no agent means no slash command.
  final String? model;
  final ValueChanged<String>? onModel;

  /// An effort chosen outside any agent, as [model] is.
  final String? effort;
  final ValueChanged<String?>? onEffort;

  /// A line under the input, inside the same reading column.
  final Widget? footer;

  @override
  State<Composer> createState() => ComposerState();
}

/// How many matches the slash menu has room for: it scrolls past this many.
const int slashRows = 6;

class ComposerState extends State<Composer> {
  String? _model;
  String? _effort;
  int _selected = 0;
  /// The first match the slash menu shows: the list scrolls with the
  /// selection, so more matches than the six rows it has room for stay
  /// reachable.
  int _top = 0;
  /// The key handler the field already had, so wrapping it does not take it
  /// away: the field's own keys still answer after this one has looked.
  FocusOnKeyEventCallback? _prevOnKey;
  bool _modelDialogOpen = false;
  bool _effortDialogOpen = false;
  bool _pickedModel = false;
  bool _pickedEffort = false;

  Ride get ride => widget.ride;

  /// The match the reader highlighted in a partial command line.
  int get slashSelected {
    final count = _slash.length;
    return count == 0 ? 0 : _selected.clamp(0, count - 1);
  }

  @override
  void initState() {
    super.initState();
    widget.text.addListener(_changed);
    // The field is the thing that has focus, so its own handler is where a
    // key is caught: wrapping it here keeps the box's keys and this screen's
    // in one place, and hands anything untouched back to the box.
    _prevOnKey = widget.focus.onKeyEvent;
    widget.focus.onKeyEvent = _key;
  }

  @override
  void dispose() {
    widget.text.removeListener(_changed);
    widget.focus.onKeyEvent = _prevOnKey;
    super.dispose();
  }

  List<String> _modelNames() => modelNames(ride.models);

  String get _currentModel {
    final chosen = widget.model ?? _model;
    if (chosen != null && chosen.isNotEmpty) return chosen;
    final agent = _agentModel() ?? '';
    if (agent.isNotEmpty) return agent;
    // An agent naming none runs on the domain's default.
    return defaultModelName(ride.models) ?? '';
  }

  List<String> _effortsOf(String model) => modelEfforts(ride.models, model);

  String? _agentEffort() {
    final selected = ride.selected;
    if (selected == null) return null;
    final effort = ride.recordOf(selected)?['effort'];
    return effort is String && effort.isNotEmpty ? effort : null;
  }

  /// The effort chosen here, or the one the domain recorded for the agent:
  /// whether the model still declares it is the domain's to decide.
  String? get _currentEffort => widget.effort ?? _effort ?? _agentEffort();

  Future<void> openModels() async {
    if (_modelDialogOpen) return;
    _modelDialogOpen = true;
    _pickedModel = false;
    try {
      final models = _modelNames();
      if (models.isEmpty) {
        await _showNoModels();
        return;
      }
      await _showMenu(
        context.l10n.selectModel,
        SizedBox(
          width: 300,
          child: _ModelMenu(
            models: models,
            current: _currentModel,
            onPick: (name) {
              _pickedModel = true;
              _chooseModel(name);
            },
          ),
        ),
      );
    } finally {
      _modelDialogOpen = false;
      if (_pickedModel && mounted) widget.focus.requestFocus();
    }
  }

  Future<void> _showNoModels() {
    final l10n = context.l10n;
    final ready = ride.modelsReady;
    return showDialog<void>(
      context: context,
      builder: (context) => ContentDialog(
        title: Text(ready ? l10n.noModelsConfigured : l10n.modelsLoading),
        content: ready
            ? Text(l10n.noModelsHint)
            : const SizedBox(height: 20, child: ProgressRing(strokeWidth: 2)),
        actions: [
          Button(
            onPressed: () => Navigator.pop(context),
            child: Text(l10n.close),
          ),
          if (ready)
            FilledButton(
              onPressed: () {
                final router = GoRouter.of(context);
                Navigator.pop(context);
                router.go('/settings');
              },
              child: Text(l10n.configureModels),
            ),
        ],
      ),
    );
  }

  /// A modal menu: it survives the soft keyboard, which a Fluent flyout does
  /// not, and moves above it as the insets grow.
  Future<void> _showMenu(String title, Widget child) {
    return showDialog<void>(
      context: context,
      barrierDismissible: true,
      builder: (context) => Padding(
        padding: EdgeInsets.only(
          bottom: MediaQuery.viewInsetsOf(context).bottom,
        ),
        child: ContentDialog(title: Text(title), content: child),
      ),
    );
  }

  void _chooseModel(String name) {
    final onModel = widget.onModel;
    if (onModel == null) {
      // A live agent: the domain owns the choice, and the stream reports it.
      _sendModel(name);
      return;
    }
    // A draft before the agent exists: the form keeps the choice, and the
    // domain refuses an effort the chosen model does not declare.
    setState(() => _model = name);
    onModel(name);
  }

  Future<void> _sendModel(String name) async {
    try {
      await ride.send({'type': 'set_model', 'model': name});
    } catch (e) {
      if (!mounted) return;
      await showFailureDialog(context, e);
    }
  }

  Future<void> openEfforts() async {
    if (_effortDialogOpen) return;
    _effortDialogOpen = true;
    _pickedEffort = false;
    try {
      await _showMenu(
        context.l10n.thinkingEffort,
        SizedBox(
          width: 240,
          child: _EffortMenu(
            levels: _effortsOf(_currentModel),
            current: _currentEffort,
            onPick: (level) {
              _pickedEffort = true;
              _chooseEffort(level);
            },
          ),
        ),
      );
    } finally {
      _effortDialogOpen = false;
      if (_pickedEffort && mounted) widget.focus.requestFocus();
    }
  }

  void _chooseEffort(String? level) {
    final onEffort = widget.onEffort;
    if (onEffort == null) {
      // A live agent: the domain owns the choice, and the stream reports it.
      _sendEffort(level);
      return;
    }
    setState(() => _effort = level);
    onEffort(level);
  }

  Future<void> _sendEffort(String? level) async {
    try {
      await ride.send({'type': 'set_effort', 'effort': ?level});
    } catch (e) {
      if (!mounted) return;
      await showFailureDialog(context, e);
    }
  }

  void _changed() => setState(() {
    _selected = 0;
    _top = 0;
  });

  KeyEventResult _key(FocusNode node, KeyEvent event) {
    if (event is! KeyDownEvent) return KeyEventResult.ignored;
    final key = event.logicalKey;
    final paste = widget.onPasteImages;
    if (paste != null &&
        key == LogicalKeyboardKey.keyV &&
        (HardwareKeyboard.instance.isControlPressed ||
            HardwareKeyboard.instance.isMetaPressed)) {
      // Text still pastes through the default shortcut; an image has no such
      // path, so it is added here.
      paste();
    }
    // Enter writes a new line, as it does in any other text box: a message
    // is sent by Cmd+Enter on a Mac and Ctrl+Enter elsewhere, so a long
    // draft is never sent by accident.
    final cmd = HardwareKeyboard.instance.isControlPressed ||
        HardwareKeyboard.instance.isMetaPressed;
    if (cmd && key == LogicalKeyboardKey.enter) {
      _send();
      return KeyEventResult.handled;
    }
    final slash = _slash;
    if (slash.isNotEmpty) {
      if (key == LogicalKeyboardKey.arrowUp) {
        setState(() {
          _selected = (_selected - 1 + slash.length) % slash.length;
          _revealSelected(slash.length);
        });
        return KeyEventResult.handled;
      }
      if (key == LogicalKeyboardKey.arrowDown) {
        setState(() {
          _selected = (_selected + 1) % slash.length;
          _revealSelected(slash.length);
        });
        return KeyEventResult.handled;
      }
      // Tab completes the highlighted match and keeps the line being
      // written, which is what a reader filling in a command expects.
      if (key == LogicalKeyboardKey.tab &&
          !HardwareKeyboard.instance.isShiftPressed) {
        final index = _selected.clamp(0, slash.length - 1);
        widget.onComplete(slash[index]['usage'].toString());
        return KeyEventResult.handled;
      }
    }
    if (key == LogicalKeyboardKey.arrowUp && widget.text.text.isEmpty) {
      widget.onTakeBack();
      return KeyEventResult.handled;
    }
    if (key == LogicalKeyboardKey.escape && widget.busy) {
      widget.onInterrupt();
      return KeyEventResult.handled;
    }
    final prev = _prevOnKey;
    return prev?.call(node, event) ?? KeyEventResult.ignored;
  }

  /// Keeps the selected match among the rows the menu shows: the list
  /// scrolls with the selection instead of running off the bottom.
  void _revealSelected(int matches) {
    if (_selected < _top) _top = _selected;
    if (_selected >= _top + slashRows) _top = _selected - (slashRows - 1);
    final last = (matches - slashRows).clamp(0, matches);
    if (_top > last) _top = last;
  }

  /// The first and the last match the menu shows, of `matches` in all.
  (int, int) _shown(int matches) => (_top, (_top + slashRows).clamp(0, matches));

  List<Map<String, dynamic>> get _slash =>
      ride.menuMatches(widget.text.text);

  void _send() {
    // Only a draft before any agent exists has to name a model; a live
    // agent's is the domain's to choose.
    if (widget.onModel != null && _currentModel.isEmpty) {
      if (_modelNames().isEmpty) {
        unawaited(_showNoModels());
      } else {
        unawaited(openModels());
      }
      return;
    }
    widget.onSubmit();
  }

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final slash = _slash;
    final (first, last) = _shown(slash.length);
    final current = _currentModel;
    final efforts = _effortsOf(current);
    final effort = _currentEffort;
    final tasks = runningTasks(ride);
    final dpr = MediaQuery.devicePixelRatioOf(context);
    return Column(
      mainAxisSize: MainAxisSize.min,
      children: [
        lineDivider,
        readingColumn(
          child: Padding(
            padding: const EdgeInsets.fromLTRB(0, 8, 0, 12),
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                if (slash.isNotEmpty)
                  Padding(
                    padding: const EdgeInsets.only(bottom: 6),
                    child: FlyoutContent(
                      padding: const EdgeInsets.all(6),
                      child: Column(
                        mainAxisSize: MainAxisSize.min,
                        children: [
                          for (var i = first; i < last; i++)
                            FlyoutListTile(
                              selected: i == slashSelected,
                              onPressed: () =>
                                  widget.onComplete('${slash[i]['usage']}'),
                              text: Row(
                                children: [
                                  SizedBox(
                                    width: 110,
                                    child: Text(
                                      '${slash[i]['usage']}',
                                      style: const TextStyle(
                                        fontSize: 12,
                                        fontFamily: 'Consolas',
                                      ),
                                    ),
                                  ),
                                  Expanded(
                                    child: Text(
                                      '${slash[i]['description']}',
                                      style: const TextStyle(fontSize: 12),
                                    ),
                                  ),
                                ],
                              ),
                            ),
                        ],
                      ),
                    ),
                  ),
                Wrap(
                  spacing: 6,
                  runSpacing: 6,
                  children: [
                    _tag(
                      label: l10n.attach,
                      trailing: FluentIcons.add,
                      tooltip: l10n.attachImage,
                      onPressed: widget.onAttach,
                    ),
                    // The sub-agents this conversation has at work: how many,
                    // and — through the tag — which and how long.
                    if (tasks.isNotEmpty)
                      _tag(
                        label: l10n.backgroundTasks(tasks.length),
                        leading: FluentIcons.robot,
                        tooltip: l10n.backgroundTasksTitle,
                        onPressed: () => showBackgroundTasks(context, ride),
                      ),
                    _tag(
                      label: current.isEmpty ? l10n.selectModel : current,
                      trailing: FluentIcons.chevron_down,
                      tooltip: current.isEmpty
                          ? l10n.selectModel
                          : l10n.switchModel,
                      onPressed: openModels,
                    ),
                    if (efforts.length > 1)
                      _tag(
                        label: effortLabel(context, effort),
                        leading: FluentIcons.lightbulb,
                        trailing: FluentIcons.chevron_down,
                        tooltip: l10n.thinkingEffort,
                        onPressed: openEfforts,
                      ),
                  ],
                ),
                if (widget.attachments.isNotEmpty)
                  Padding(
                    padding: const EdgeInsets.only(top: 8),
                    child: Wrap(
                      spacing: 6,
                      runSpacing: 6,
                      children: [
                        for (var i = 0; i < widget.attachments.length; i++)
                          Stack(
                            children: [
                              ClipRRect(
                                borderRadius: BorderRadius.circular(6),
                                child: Image.memory(
                                  widget.attachments[i].bytes,
                                  width: 54,
                                  height: 54,
                                  cacheWidth: (54 * dpr).round(),
                                  cacheHeight: (54 * dpr).round(),
                                  fit: BoxFit.cover,
                                ),
                              ),
                              Positioned(
                                top: 0,
                                right: 0,
                                child: SizedBox(
                                  width: 20,
                                  height: 20,
                                  child: IconButton(
                                    onPressed: () => widget.onRemove(i),
                                    icon: const Icon(
                                      FluentIcons.cancel,
                                      size: 12,
                                    ),
                                    style: flatIconButtonStyle,
                                  ),
                                ),
                              ),
                            ],
                          ),
                      ],
                    ),
                  ),
                const SizedBox(height: 8),
                _input(),
                if (widget.footer != null) widget.footer!,
              ],
            ),
          ),
        ),
      ],
    );
  }

  Widget _input() {
    final l10n = context.l10n;
    // A stop is for a click that would otherwise have nothing to send: a
    // draft waiting in the box is a message for the inbox even while the
    // agent answers, and sending it there interrupts nothing. Spacing alone
    // is no draft — `onSubmit` trims the same way — and pictures are one
    // whether or not words came with them.
    final draft =
        widget.text.text.trim().isNotEmpty || widget.attachments.isNotEmpty;
    final stop = widget.busy && !draft;
    // The key handler is not wrapped around this: it is on the field's own
    // focus node, set in initState, so the keys belong to the box that has
    // the focus and nothing has to be refocused to catch them.
    return Tooltip(
      message: l10n.composerHint,
      child: Stack(
        children: [
          // The button no longer lives in the field's suffix: a suffix is a
          // row sibling of the text, and with the box aligned to its end a
          // single line hangs at the button's height instead of the middle.
          // Layered here, the text alone sets the line's height and
          // TextAlignVertical centers it in the button's 40px floor.
          ConstrainedBox(
            constraints: const BoxConstraints(minHeight: 40),
            child: TextBox(
              controller: widget.text,
              focusNode: widget.focus,
              minLines: 1,
              maxLines: 8,
              style: const TextStyle(fontSize: 13.5),
              placeholder: widget.placeholder ?? l10n.messagePlaceholder,
              placeholderStyle: const TextStyle(fontSize: 13.5),
              // The right inset clears the 35px the send button keeps.
              padding: const EdgeInsets.fromLTRB(12, 9, 40, 9),
              textAlignVertical: TextAlignVertical.center,
            ),
          ),
          Positioned(
            right: 5,
            bottom: 5,
            child: Tooltip(
              message: stop ? l10n.interrupt : l10n.send,
              child: SizedBox(
                width: 30,
                height: 30,
                child: FilledButton(
                  onPressed: () {
                    if (stop) {
                      widget.onInterrupt();
                    } else {
                      _send();
                    }
                  },
                  style: const ButtonStyle(
                    padding: WidgetStatePropertyAll(EdgeInsets.zero),
                  ),
                  child: Icon(
                    stop ? FluentIcons.stop_solid : FluentIcons.send,
                    size: 14,
                  ),
                ),
              ),
            ),
          ),
        ],
      ),
    );
  }

  Widget _tag({
    required String label,
    IconData? leading,
    IconData? trailing,
    required String tooltip,
    required VoidCallback onPressed,
  }) {
    return Tooltip(
      message: tooltip,
      child: SizedBox(
        height: 26,
        child: Button(
          onPressed: onPressed,
          style: _tagButtonStyle,
          child: Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              if (leading != null) ...[
                Icon(leading, size: 12),
                const SizedBox(width: 5),
              ],
              ConstrainedBox(
                constraints: const BoxConstraints(maxWidth: 240),
                child: Text(
                  label,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: const TextStyle(fontSize: 12, height: 1),
                ),
              ),
              if (trailing != null) ...[
                const SizedBox(width: 5),
                Icon(trailing, size: 12),
              ],
            ],
          ),
        ),
      ),
    );
  }

  String? _agentModel() {
    final selected = ride.selected;
    if (selected == null) return null;
    final record = ride.recordOf(selected);
    return record == null ? null : '${record['model'] ?? ''}';
  }
}

/// Whether a soft keyboard can appear. The model dialog opens with its filter
/// unfocused here, so choosing a model does not summon the keyboard first.
bool get _softKeyboardPlatform =>
    defaultTargetPlatform == TargetPlatform.android ||
    defaultTargetPlatform == TargetPlatform.iOS;

class _ModelMenu extends StatefulWidget {
  const _ModelMenu({
    required this.models,
    required this.current,
    required this.onPick,
  });

  final List<String> models;
  final String current;
  final ValueChanged<String> onPick;

  @override
  State<_ModelMenu> createState() => _ModelMenuState();
}

class _ModelMenuState extends State<_ModelMenu> {
  final _filter = TextEditingController();
  final _filterFocus = FocusNode();
  int _index = 0;

  @override
  void initState() {
    super.initState();
    final at = widget.models.indexOf(widget.current);
    if (at > 0) _index = at;
    // A soft keyboard collapses a flyout anchored to the composer, so only
    // pointer platforms open with the filter focused.
    if (!_softKeyboardPlatform) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted) _filterFocus.requestFocus();
      });
    }
  }

  @override
  void dispose() {
    _filter.dispose();
    _filterFocus.dispose();
    super.dispose();
  }

  List<String> get _matches {
    final query = _filter.text.toLowerCase();
    return widget.models
        .where((name) => query.isEmpty || name.toLowerCase().contains(query))
        .toList();
  }

  KeyEventResult _key(FocusNode node, KeyEvent event) {
    if (event is! KeyDownEvent) return KeyEventResult.ignored;
    final key = event.logicalKey;
    final matches = _matches;
    if (key == LogicalKeyboardKey.arrowUp && matches.isNotEmpty) {
      setState(() => _index = (_index - 1 + matches.length) % matches.length);
      return KeyEventResult.handled;
    }
    if (key == LogicalKeyboardKey.arrowDown && matches.isNotEmpty) {
      setState(() => _index = (_index + 1) % matches.length);
      return KeyEventResult.handled;
    }
    if (key == LogicalKeyboardKey.enter && matches.isNotEmpty) {
      _pick(matches[_index.clamp(0, matches.length - 1)]);
      return KeyEventResult.handled;
    }
    if (key == LogicalKeyboardKey.escape) {
      Navigator.of(context).maybePop();
      return KeyEventResult.handled;
    }
    return KeyEventResult.ignored;
  }

  void _pick(String name) {
    widget.onPick(name);
    Navigator.of(context).maybePop();
  }

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final matches = _matches;
    return Column(
      mainAxisSize: MainAxisSize.min,
      children: [
        Focus(
          onKeyEvent: _key,
          child: TextBox(
            controller: _filter,
            focusNode: _filterFocus,
            style: const TextStyle(fontSize: 12.5),
            placeholder: l10n.filterModels,
            placeholderStyle: const TextStyle(fontSize: 12.5),
            padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
            onChanged: (_) => setState(() => _index = 0),
          ),
        ),
        lineDivider,
        ConstrainedBox(
          constraints: const BoxConstraints(maxHeight: 220),
          child: matches.isEmpty
              ? Padding(
                  padding: const EdgeInsets.all(10),
                  child: Text(
                    widget.models.isEmpty
                        ? l10n.noModelsConfigured
                        : l10n.noMatchingModel,
                    style: const TextStyle(fontSize: 12),
                  ),
                )
              : ListView.builder(
                  shrinkWrap: true,
                  padding: const EdgeInsets.only(top: 5),
                  itemCount: matches.length,
                  itemBuilder: (context, index) => FlyoutListTile(
                    selected: index == _index,
                    onPressed: () => _pick(matches[index]),
                    text: Text(
                      matches[index],
                      style: const TextStyle(fontSize: 12.5),
                    ),
                  ),
                ),
        ),
      ],
    );
  }
}

/// Every effort the model accepts, then what the model's own default is.
class _EffortMenu extends StatefulWidget {
  const _EffortMenu({
    required this.levels,
    required this.current,
    required this.onPick,
  });

  final List<String> levels;
  final String? current;
  final ValueChanged<String?> onPick;

  @override
  State<_EffortMenu> createState() => _EffortMenuState();
}

class _EffortMenuState extends State<_EffortMenu> {
  int _index = 0;

  List<String?> get _options => [null, ...widget.levels];

  @override
  void initState() {
    super.initState();
    final at = _options.indexOf(widget.current);
    if (at > 0) _index = at;
  }

  KeyEventResult _key(FocusNode node, KeyEvent event) {
    if (event is! KeyDownEvent) return KeyEventResult.ignored;
    final key = event.logicalKey;
    final options = _options;
    if (key == LogicalKeyboardKey.arrowUp) {
      setState(() => _index = (_index - 1 + options.length) % options.length);
      return KeyEventResult.handled;
    }
    if (key == LogicalKeyboardKey.arrowDown) {
      setState(() => _index = (_index + 1) % options.length);
      return KeyEventResult.handled;
    }
    if (key == LogicalKeyboardKey.enter) {
      _pick(options[_index.clamp(0, options.length - 1)]);
      return KeyEventResult.handled;
    }
    if (key == LogicalKeyboardKey.escape) {
      Navigator.of(context).maybePop();
      return KeyEventResult.handled;
    }
    return KeyEventResult.ignored;
  }

  void _pick(String? level) {
    widget.onPick(level);
    Navigator.of(context).maybePop();
  }

  @override
  Widget build(BuildContext context) {
    final theme = FluentTheme.of(context);
    final options = _options;
    return Focus(
      autofocus: true,
      onKeyEvent: _key,
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          for (var index = 0; index < options.length; index++)
            FlyoutListTile(
              selected: index == _index,
              onPressed: () => _pick(options[index]),
              text: Row(
                children: [
                  Expanded(
                    child: Column(
                      mainAxisSize: MainAxisSize.min,
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Text(
                          effortLabel(context, options[index]),
                          style: const TextStyle(fontSize: 12.5),
                        ),
                        Text(
                          effortHint(context, options[index]),
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: TextStyle(
                            fontSize: 11,
                            color: theme.resources.textFillColorSecondary,
                          ),
                        ),
                      ],
                    ),
                  ),
                ],
              ),
            ),
        ],
      ),
    );
  }
}

const _tagButtonStyle = ButtonStyle(
  padding: WidgetStatePropertyAll(EdgeInsets.symmetric(horizontal: 10)),
  shape: WidgetStatePropertyAll(StadiumBorder()),
  elevation: WidgetStatePropertyAll(0),
);
