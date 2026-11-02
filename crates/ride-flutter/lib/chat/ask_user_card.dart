import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter/gestures.dart' show kPrimaryButton;
import 'package:flutter/scheduler.dart' show SchedulerBinding;

import '../app_state.dart';
import '../errors.dart';
import '../l10n/l10n.dart';

/// The card an `ask_user` call leaves in the story: its question and choices
/// while it waits, and the answer it got once it is over.
class AskUserCard extends StatefulWidget {
  const AskUserCard({
    super.key,
    required this.ride,
    required this.questions,
    this.waiting,
    this.outcome,
    this.answers = const [],
    this.allowDismiss = true,
  });

  final Ride ride;

  /// The questions the call asked, as the model wrote them.
  final List<Map<String, dynamic>> questions;

  /// The id of the question waiting for the user, when this call is the one
  /// it waits on.
  final String? waiting;

  /// How the call ended for the user: `answered`, `skipped` or `cancelled`.
  final String? outcome;

  /// The rows the call answered, each naming its question's index.
  final List<Map<String, dynamic>> answers;

  /// Whether the card offers to leave the question by interrupting the run
  /// that asks it. A Story does not: its next move is the player's to
  /// make.
  final bool allowDismiss;

  @override
  State<AskUserCard> createState() => _AskUserCardState();
}

class _AskUserCardState extends State<AskUserCard> {
  final Map<int, Set<String>> _chosen = {};
  final Map<int, TextEditingController> _other = {};
  final Map<int, FocusNode> _focuses = {};
  final Map<int, bool> _otherFilled = {};
  bool _sending = false;
  String? _error;
  bool _holdingFocus = false;
  bool _interrupting = false;
  int _page = 0;

  bool get _waiting => widget.waiting != null;
  bool get _skipped => widget.outcome == 'skipped';
  bool get _cancelled => widget.outcome == 'cancelled';

  List<Map<String, dynamic>> get _rows => widget.answers;

  @override
  void initState() {
    super.initState();
    for (var at = 0; at < widget.questions.length; at++) {
      _chosen[at] = <String>{};
      _other[at] = TextEditingController();
      final focus = FocusNode();
      _focuses[at] = focus;
      focus.addListener(() {
        // Reaching the other answer by any route drops the picked option:
        // the field is the live answer from then on.
        if (focus.hasFocus) _takeOther(at);
      });
    }
  }

  @override
  void dispose() {
    for (final controller in _other.values) {
      controller.dispose();
    }
    for (final focus in _focuses.values) {
      focus.dispose();
    }
    super.dispose();
  }

  bool _multi(int at) => widget.questions[at]['multi_select'] == true;

  bool _custom(int at) => widget.questions[at]['free_text'] == true;

  /// What the call answered for question `at`: the row names its index, so
  /// repeated question texts cannot answer each other.
  List<String> _answered(int at) {
    for (final row in _rows) {
      if ((row['index'] as num?)?.toInt() == at) {
        return ((row['answers'] as List?) ?? const []).cast<String>();
      }
    }
    return const [];
  }

  void _pick(int at, String label) {
    final focus = _focuses[at]!;
    final wasFocused = focus.hasFocus;
    setState(() {
      final chosen = _chosen[at]!;
      if (_multi(at)) {
        if (!chosen.remove(label)) chosen.add(label);
      } else {
        chosen
          ..clear()
          ..add(label);
        _other[at]!.clear();
        _otherFilled[at] = false;
      }
    });
    if (wasFocused) {
      _holdingFocus = true;
      // Closing the text input connection in the press holds the next vsync on
      // macOS until the mouse is released. Do it at the start of the frame the
      // press scheduled, after its vsync, so the pick and the released field
      // paint in the same frame.
      SchedulerBinding.instance.scheduleFrameCallback((_) {
        _holdingFocus = false;
        if (mounted && focus.hasFocus) {
          focus.unfocus();
          FocusManager.instance.applyFocusChangesIfNeeded();
        }
      });
    }
  }

  /// The other answer takes over from a picked option.
  void _takeOther(int at, [Offset? press]) {
    final focus = _focuses[at]!;
    if (!focus.hasFocus) {
      focus.requestFocus();
      // Focus otherwise lands a microtask after the press, which can miss the
      // frame that paints the option's deselection; apply it in the press.
      FocusManager.instance.applyFocusChangesIfNeeded();
    }
    if (press != null) _placeCaret(at, press);
    if (!_multi(at) && (_chosen[at]?.isNotEmpty ?? false)) {
      setState(() => _chosen[at]!.clear());
    }
  }

  /// Puts the caret where the press landed and restarts its blink now. The
  /// field does both only once its tap gesture resolves on release, which
  /// leaves an already focused field with its caret still blinked off when
  /// the press arrives.
  void _placeCaret(int at, Offset global) {
    final editable = _focuses[at]!.context
        ?.findAncestorStateOfType<EditableTextState>();
    if (editable == null) return;
    final render = editable.renderEditable;
    if (!render.hasSize) return;
    final value = editable.textEditingValue;
    final offset = render
        .getPositionForPoint(render.globalToLocal(global))
        .offset
        .clamp(0, value.text.length);
    final selection = value.selection;
    editable.userUpdateTextEditingValue(
      value.copyWith(
        selection: selection.isCollapsed && selection.extentOffset == offset
            // An unchanged selection does not restart the blink; flipping the
            // affinity changes it without moving the caret.
            ? TextSelection.collapsed(
                offset: offset,
                affinity: selection.affinity == TextAffinity.downstream
                    ? TextAffinity.upstream
                    : TextAffinity.downstream,
              )
            : TextSelection.collapsed(offset: offset),
      ),
      SelectionChangedCause.tap,
    );
  }

  void _typed(int at) {
    final filled = _other[at]!.text.trim().isNotEmpty;
    if ((_otherFilled[at] ?? false) == filled) return;
    _otherFilled[at] = filled;
    setState(() {
      if (filled && !_multi(at)) _chosen[at]!.clear();
    });
  }

  List<String> _values(int at) {
    final other = _custom(at) ? _other[at]!.text.trim() : '';
    final chosen = (_chosen[at] ?? const <String>{}).toList();
    if (other.isEmpty) return chosen;
    return _multi(at) ? [...chosen, other] : [other];
  }

  bool get _answeredAll =>
      widget.questions.isNotEmpty &&
      [for (var at = 0; at < widget.questions.length; at++) at]
          .every((at) => _values(at).isNotEmpty);

  bool _pageAnswered(int at) =>
      widget.questions.isNotEmpty && _values(at).isNotEmpty;

  void _go(int page) {
    if (page < 0 || page >= widget.questions.length) return;
    _focuses[_page]?.unfocus();
    setState(() => _page = page);
  }

  Future<void> _send() async {
    if (_sending) return;
    setState(() {
      _sending = true;
      _error = null;
    });
    final answers = [
      for (var at = 0; at < widget.questions.length; at++)
        {'question': at, 'values': _values(at)},
    ];
    final error = await widget.ride.answerQuestion(widget.waiting!, answers);
    if (!mounted) return;
    setState(() {
      _sending = false;
      _error = error == null ? null : errorText(context, error);
    });
  }

  /// Stops the run behind a live question. Its end drops the question, and
  /// with it this card.
  Future<void> _interrupt() async {
    if (_sending || _interrupting) return;
    setState(() {
      _interrupting = true;
      _error = null;
    });
    final failure = await widget.ride.interrupt();
    if (!mounted || failure == null) return;
    setState(() {
      _interrupting = false;
      _error = errorText(context, failure);
    });
  }

  @override
  Widget build(BuildContext context) {
    if (!_waiting) return _settled(context);
    final l10n = context.l10n;
    final theme = FluentTheme.of(context);
    final accent = theme.accentColor.defaultBrushFor(theme.brightness);
    final muted = theme.resources.textFillColorSecondary;
    final questions = widget.questions;
    return SizedBox(
      width: double.infinity,
      child: Card(
        margin: EdgeInsets.zero,
        padding: const EdgeInsets.fromLTRB(16, 13, 16, 12),
        borderRadius: BorderRadius.circular(12),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Row(
              children: [
                Icon(
                  FluentIcons.status_circle_question_mark,
                  size: 14,
                  color: accent,
                ),
                const SizedBox(width: 8),
                Expanded(
                  child: Text(
                    l10n.makeChoice,
                    style: const TextStyle(
                      fontSize: 13.5,
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                ),
                Text(
                  questions.length > 1
                      ? '${_page + 1} / ${questions.length}'
                      : l10n.questionCount(questions.length),
                  style: TextStyle(fontSize: 11.5, color: muted),
                ),
              ],
            ),
            const SizedBox(height: 10),
            if (questions.isNotEmpty)
              _question(context, _page, questions[_page]),
            if (_error != null) ...[
              const SizedBox(height: 8),
              Text(
                _error!,
                style: TextStyle(
                  fontSize: 12,
                  color: theme.resources.systemFillColorCritical,
                ),
              ),
            ],
            const SizedBox(height: 10),
            Row(
              children: [
                if (widget.allowDismiss)
                  Button(
                    onPressed: _sending || _interrupting
                        ? null
                        : () => _interrupt(),
                    child: Text(l10n.interrupt),
                  ),
                const Spacer(),
                if (_page > 0) ...[
                  Button(
                    onPressed: _sending || _interrupting
                        ? null
                        : () => _go(_page - 1),
                    child: Text(l10n.back),
                  ),
                  const SizedBox(width: 8),
                ],
                if (_page < questions.length - 1)
                  FilledButton(
                    onPressed:
                        _sending || _interrupting || !_pageAnswered(_page)
                        ? null
                        : () => _go(_page + 1),
                    child: Text(l10n.next),
                  )
                else
                  FilledButton(
                    onPressed: _sending || _interrupting || !_answeredAll
                        ? null
                        : () => _send(),
                    child: Text(_sending ? l10n.sending : l10n.answer),
                  ),
              ],
            ),
          ],
        ),
      ),
    );
  }

  /// What the call leaves behind once it is over: each question with the
  /// answer it got, compacted to a question-and-answer pair. A skipped or
  /// cancelled ask keeps its questions, so they can still be read.
  Widget _settled(BuildContext context) {
    final theme = FluentTheme.of(context);
    final muted = theme.resources.textFillColorSecondary;
    if (_skipped || _cancelled) {
      return Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          for (var at = 0; at < widget.questions.length; at++) ...[
            if (at > 0) const SizedBox(height: 12),
            Text(
              '${widget.questions[at]['question'] ?? ''}',
              style: TextStyle(
                fontSize: 12.5,
                height: 1.4,
                fontWeight: FontWeight.w600,
                color: muted,
              ),
            ),
            const SizedBox(height: 4),
            Row(
              children: [
                Icon(
                  _cancelled ? FluentIcons.cancel : FluentIcons.check_mark,
                  size: 12,
                  color: muted,
                ),
                const SizedBox(width: 7),
                Text(
                  _cancelled
                      ? context.l10n.choiceCancelled
                      : context.l10n.choiceSkipped,
                  style: TextStyle(fontSize: 12.5, height: 1.4, color: muted),
                ),
              ],
            ),
          ],
        ],
      );
    }
    final shown = [
      for (var at = 0; at < widget.questions.length; at++)
        if (_answered(at).isNotEmpty) at,
    ];
    if (shown.isEmpty) return const SizedBox.shrink();
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        for (var row = 0; row < shown.length; row++) ...[
          if (row > 0) const SizedBox(height: 12),
          Text(
            '${widget.questions[shown[row]]['question'] ?? ''}',
            style: TextStyle(
              fontSize: 12.5,
              height: 1.4,
              fontWeight: FontWeight.w600,
              color: muted,
            ),
          ),
          for (final answer in _answered(shown[row]))
            _settledAnswer(shown[row], answer),
        ],
      ],
    );
  }

  /// An answered choice, with the direction it pointed in when the option
  /// gave one.
  Widget _settledAnswer(int at, String answer) {
    final theme = FluentTheme.of(context);
    final muted = theme.resources.textFillColorSecondary;
    final accent = theme.accentColor.defaultBrushFor(theme.brightness);
    final description = _descriptionOf(at, answer);
    return Padding(
      padding: const EdgeInsets.only(top: 2),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Padding(
            padding: const EdgeInsets.only(top: 3),
            child: Icon(FluentIcons.check_mark, size: 12, color: accent),
          ),
          const SizedBox(width: 7),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  answer,
                  style: const TextStyle(fontSize: 12.5, height: 1.4),
                ),
                if (description.isNotEmpty)
                  Padding(
                    padding: const EdgeInsets.only(top: 1),
                    child: Text(
                      description,
                      style: TextStyle(
                        fontSize: 11.5,
                        height: 1.35,
                        color: muted,
                      ),
                    ),
                  ),
              ],
            ),
          ),
        ],
      ),
    );
  }

  /// The description question `at` offered for `answer`, if the answer took
  /// that option; a written answer has none.
  String _descriptionOf(int at, String answer) {
    final options = (widget.questions[at]['options'] as List?) ?? const [];
    for (final option in options) {
      final map = (option as Map).cast<String, dynamic>();
      if ('${map['label'] ?? ''}' == answer) {
        return '${map['description'] ?? ''}';
      }
    }
    return '';
  }

  Widget _question(
    BuildContext context,
    int at,
    Map<String, dynamic> question,
  ) {
    final theme = FluentTheme.of(context);
    final muted = theme.resources.textFillColorSecondary;
    final options = ((question['options'] as List?) ?? const [])
        .map((option) => (option as Map).cast<String, dynamic>())
        .toList();
    final chosen = _chosen[at] ?? const <String>{};
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(
          '${question['question'] ?? ''}',
          style: const TextStyle(fontSize: 13.5, height: 1.4),
        ),
        const SizedBox(height: 7),
        for (final option in options)
          _option(
            at: at,
            label: '${option['label'] ?? ''}',
            description: '${option['description'] ?? ''}',
            selected: chosen.contains('${option['label'] ?? ''}'),
          ),
        if (_custom(at)) ...[
          const SizedBox(height: 7),
          Listener(
            // Take the field on press, not after the tap gesture wins: a
            // text field waits on its double-tap recognizer, so the caret
            // would otherwise land a beat after the click, and the picked
            // option would stay selected until the first keystroke.
            onPointerDown: (event) {
              if (event.buttons == kPrimaryButton) {
                _takeOther(at, event.position);
              }
            },
            child: TextBox(
              controller: _other[at],
              focusNode: _focuses[at],
              minLines: 1,
              maxLines: 8,
              placeholder: context.l10n.otherAnswer,
              placeholderStyle: TextStyle(fontSize: 12, color: muted),
              style: const TextStyle(fontSize: 12.5),
              padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
              // The default releases focus on any outside press, including a
              // pick, which would close the input connection before the pick
              // paints. A pick releases it after that frame instead.
              onTapOutside: (_) {
                if (!_holdingFocus) _focuses[at]!.unfocus();
              },
              onChanged: (_) => _typed(at),
            ),
          ),
        ],
      ],
    );
  }

  Widget _option({
    required int at,
    required String label,
    required String description,
    required bool selected,
  }) {
    final theme = FluentTheme.of(context);
    final accent = theme.accentColor.defaultBrushFor(theme.brightness);
    final muted = theme.resources.textFillColorSecondary;
    return MouseRegion(
      cursor: SystemMouseCursors.click,
      child: Listener(
        // Pick on press, not on tap: the surrounding list keeps the tap
        // gesture pending until release, so the choice would lag the click.
        behavior: HitTestBehavior.opaque,
        onPointerDown: (event) {
          if (event.buttons == kPrimaryButton) _pick(at, label);
        },
        child: Container(
          margin: const EdgeInsets.only(top: 4),
          padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 7),
          decoration: BoxDecoration(
            color: selected ? accent.withValues(alpha: 0.09) : null,
            border: Border.all(
              color: selected
                  ? accent.withValues(alpha: 0.35)
                  : theme.resources.controlStrokeColorDefault,
            ),
            borderRadius: BorderRadius.circular(7),
          ),
          child: Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Padding(
                padding: const EdgeInsets.only(top: 1),
                child: _mark(selected: selected, multi: _multi(at)),
              ),
              const SizedBox(width: 9),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      label,
                      style: const TextStyle(
                        fontSize: 12.5,
                        fontWeight: FontWeight.w500,
                      ),
                    ),
                    if (description.isNotEmpty)
                      Padding(
                        padding: const EdgeInsets.only(top: 2),
                        child: Text(
                          description,
                          style: TextStyle(
                            fontSize: 11.5,
                            height: 1.35,
                            color: muted,
                          ),
                        ),
                      ),
                  ],
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }

  Widget _mark({required bool selected, required bool multi}) {
    final theme = FluentTheme.of(context);
    final accent = theme.accentColor.defaultBrushFor(theme.brightness);
    final muted = theme.resources.textFillColorSecondary;
    if (!multi) {
      return Icon(
        selected ? FluentIcons.radio_btn_on : FluentIcons.radio_btn_off,
        size: 14,
        color: selected ? accent : muted,
      );
    }
    return Container(
      width: 14,
      height: 14,
      decoration: BoxDecoration(
        color: selected ? accent : null,
        border: Border.all(color: selected ? accent : muted),
        borderRadius: BorderRadius.circular(3),
      ),
      child: selected
          ? Icon(
              FluentIcons.check_mark,
              size: 9,
              color: theme.resources.textOnAccentFillColorPrimary,
            )
          : null,
    );
  }
}
