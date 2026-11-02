import 'dart:async';

import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter_markdown_plus/flutter_markdown_plus.dart';

import '../app_state.dart';
import '../l10n/l10n.dart';
import '../src/rust/api.dart' as rust;
import '../ui/disclosure.dart';
import '../ui/reference_images.dart';
import 'ask_user_card.dart';
import 'chat_image.dart';
import 'chat_video.dart';
import 'elapsed.dart';
import 'file_card.dart';
import 'markdown.dart';
import 'media.dart';
import 'tool_row.dart';

/// One part of a row, drawn by its kind: text, dialogue, a thought, a tool
/// call, a question, an image, a notice or a control.
class RowPart extends StatelessWidget {
  const RowPart({
    super.key,
    required this.ride,
    required this.id,
    required this.part,
    required this.onToggleThinking,
    required this.onToggleTool,
  });

  final Ride ride;
  final String id;
  final rust.PartView part;
  final void Function(String row, int block)? onToggleThinking;
  final void Function(String row, String call)? onToggleTool;

  @override
  Widget build(BuildContext context) {
    final theme = FluentTheme.of(context);
    final muted = theme.resources.textFillColorSecondary;
    final accent = theme.accentColor.defaultBrushFor(theme.brightness);
    final kind = part.kind();
    switch (kind) {
      case 'text':
        // A message a person wrote is the text they typed: its markup is
        // shown, not rendered.
        return SelectableText(part.text() ?? '', style: bodyStyle);
      case 'markdown':
        return MarkdownBody(
          data: part.text() ?? '',
          selectable: true,
          styleSheet: markdownStyle(context),
          builders: markdownBuilders(
            ride,
            (part.sizes() as Map?)?.cast<String, dynamic>(),
          ),
        );
      case 'image':
        final url = part.url() ?? '';
        if (assetPath(url) case final asset? when !isMediaPath(ride, asset)) {
          return const SizedBox.shrink();
        }
        return Padding(
          padding: const EdgeInsets.symmetric(vertical: 4),
          child: ChatImage(
            ride: ride,
            url: url,
            alt: part.alt() ?? '',
            width: part.width(),
            height: part.height(),
          ),
        );
      case 'video':
        final url = part.url() ?? '';
        if (assetPath(url) case final asset? when !isMediaPath(ride, asset)) {
          return const SizedBox.shrink();
        }
        return Padding(
          padding: const EdgeInsets.symmetric(vertical: 4),
          child: ChatVideo(ride: ride, url: url),
        );
      case 'file':
        final url = part.url() ?? '';
        if (assetPath(url) case final asset? when !isMediaPath(ride, asset)) {
          return const SizedBox.shrink();
        }
        return Padding(
          padding: const EdgeInsets.symmetric(vertical: 4),
          child: FileCard(
            ride: ride,
            url: url,
            name: part.name() ?? '',
            size: part.size()?.toInt(),
          ),
        );
      case 'say':
        final name = part.name() ?? '';
        final text = part.text() ?? '';
        return Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            MediaAvatar(
              ride: ride,
              owner: ride.selected ?? '',
              url: part.avatar() ?? '',
              size: 28,
            ),
            const SizedBox(width: 8),
            Flexible(
              child: LayoutBuilder(
                builder: (context, constraints) => ConstrainedBox(
                  constraints: BoxConstraints(
                    maxWidth: constraints.maxWidth * 0.84,
                  ),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      if (name.isNotEmpty)
                        Padding(
                          padding: const EdgeInsets.only(left: 2, bottom: 4),
                          child: Text(
                            name,
                            style: TextStyle(
                              fontSize: 11.5,
                              fontWeight: FontWeight.w600,
                              color: accent,
                            ),
                          ),
                        ),
                      Container(
                        decoration: BoxDecoration(
                          color: theme.resources.cardBackgroundFillColorDefault,
                          border: Border.all(
                            color: theme.resources.surfaceStrokeColorDefault,
                          ),
                          borderRadius: const BorderRadius.only(
                            topLeft: Radius.circular(4),
                            topRight: Radius.circular(10),
                            bottomLeft: Radius.circular(10),
                            bottomRight: Radius.circular(10),
                          ),
                        ),
                        padding: const EdgeInsets.symmetric(
                          horizontal: 13,
                          vertical: 9,
                        ),
                        child: MarkdownBody(
                          data: text,
                          selectable: true,
                          styleSheet: markdownStyle(context),
                          builders: markdownBuilders(
                            ride,
                            (part.sizes() as Map?)?.cast<String, dynamic>(),
                          ),
                        ),
                      ),
                    ],
                  ),
                ),
              ),
            ),
          ],
        );
      case 'thinking':
        final open = part.open();
        final startedAt = _moment(part.startedAt());
        final endedAt = _moment(part.endedAt());
        final ended = part.ended();
        return Disclosure(
          open: open,
          onToggle: () {
            final block = part.block() ?? 0;
            final toggle = onToggleThinking;
            if (toggle == null) {
              ride.toggleThinking(id, block);
            } else {
              toggle(id, block);
            }
          },
          header: [
            Icon(FluentIcons.lightbulb, size: 14, color: muted),
            const SizedBox(width: 8),
            Text(
              context.l10n.thinking,
              style: const TextStyle(
                fontSize: 12.5,
                fontWeight: FontWeight.w600,
              ),
            ),
            if (startedAt != null) ...[
              const Spacer(),
              _ThinkingClock(
                startedAt: startedAt,
                endedAt: endedAt,
                ticking: !ended,
                style: TextStyle(fontSize: 11.5, color: muted),
              ),
            ],
          ],
          body: MarkdownBody(
            data: part.text() ?? '',
            selectable: true,
            styleSheet: thinkingStyle(context),
            builders: markdownBuilders(ride),
          ),
        );
      case 'ask':
        final questions = ((part.questions() as List?) ?? const [])
            .whereType<Map>()
            .map((question) => question.cast<String, dynamic>())
            .toList();
        // The waiting card is the list's own tail, so the input it owns keeps
        // its focus while the record behind it is rebuilt. The view marks the
        // one ask the run waits on; any other ask keeps its answered row.
        if (part.pending()) {
          return const SizedBox.shrink();
        }
        final answers = ((part.answers() as List?) ?? const [])
            .whereType<Map>()
            .map((row) => row.cast<String, dynamic>())
            .toList();
        return Padding(
          padding: const EdgeInsets.only(top: 8, bottom: 16),
          child: AskUserCard(
            key: ValueKey('ask:${part.call()}'),
            ride: ride,
            questions: questions,
            outcome: part.outcome(),
            answers: answers,
          ),
        );
      case 'tool':
        final call = part.call() ?? '';
        return ToolRow(
          part: part,
          open: ride.toolOpen(id, call),
          onToggle: () {
            final toggle = onToggleTool;
            if (toggle == null) {
              ride.toggleTool(id, call);
            } else {
              toggle(id, call);
            }
          },
        );
      case 'notice':
        final failed = part.failed();
        final text = part.notice() == 'interrupted'
            ? context.l10n.interrupted
            : (part.text() ?? '');
        return Padding(
          padding: const EdgeInsets.symmetric(vertical: 4),
          child: Center(
            child: Text(
              text,
              style: TextStyle(
                fontSize: 12.5,
                color: failed ? theme.resources.systemFillColorCritical : muted,
              ),
            ),
          ),
        );
      default:
        return const SizedBox.shrink();
    }
  }
}

/// A timestamp a record carries, parsed to the moment it names. The daemon
/// writes nanoseconds; Dart reads microseconds.
DateTime? _moment(Object? value) {
  if (value is! String) return null;
  return DateTime.tryParse(value)?.toUtc();
}

/// The time a thinking block has taken, worked out from when it began and
/// when it gave way. While it has not ended, it ticks with the local clock.
class _ThinkingClock extends StatefulWidget {
  const _ThinkingClock({
    required this.startedAt,
    required this.endedAt,
    required this.ticking,
    required this.style,
  });

  final DateTime startedAt;
  final DateTime? endedAt;

  /// Whether the thought is still going, and the clock still follows it.
  final bool ticking;
  final TextStyle style;

  @override
  State<_ThinkingClock> createState() => _ThinkingClockState();
}

class _ThinkingClockState extends State<_ThinkingClock> {
  Timer? _tick;

  @override
  void initState() {
    super.initState();
    _follow();
  }

  @override
  void didUpdateWidget(_ThinkingClock old) {
    super.didUpdateWidget(old);
    if (old.startedAt != widget.startedAt ||
        old.endedAt != widget.endedAt ||
        old.ticking != widget.ticking) {
      _follow();
    }
  }

  void _follow() {
    _tick?.cancel();
    _tick = null;
    if (widget.ticking) {
      _tick = Timer.periodic(const Duration(milliseconds: 100), (_) {
        if (mounted) setState(() {});
      });
    }
  }

  @override
  void dispose() {
    _tick?.cancel();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final ms = (widget.endedAt ?? DateTime.now())
        .difference(widget.startedAt)
        .inMilliseconds;
    if (ms <= 0) return const SizedBox.shrink();
    return Text(
      context.l10n.elapsedTime(formatElapsed(ms)),
      style: widget.style,
    );
  }
}
