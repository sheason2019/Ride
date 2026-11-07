import 'package:fluent_ui/fluent_ui.dart';

import '../app_state.dart';
import '../l10n/l10n.dart';
import '../src/rust/api.dart' as rust;
import '../ui/control_label.dart';
import '../ui/disclosure.dart';
import '../ui/time_label.dart';
import 'chat_image.dart';
import 'part_view.dart';

/// The side of an attachment's slot above a message: square, as the composer
/// shows what is about to be sent.
const _attachmentSide = 72.0;

class ChatRow extends StatefulWidget {
  const ChatRow({
    super.key,
    required this.ride,
    required this.row,
    this.read = 0,
    this.hideSender = false,
    this.onToggleThinking,
    this.onToggleTool,
    this.onToggleReport,
  });

  final Ride ride;
  final rust.RowView row;
  final bool hideSender;

  /// How many times the row was told it moved. The handle is the record and
  /// does not change, so this is what says the row was read again.
  final int read;

  /// Opens or closes a thinking block; the list anchors the row around it.
  final void Function(String row, int block)? onToggleThinking;

  /// Opens or closes a tool call's arguments and answer.
  final void Function(String row, String call)? onToggleTool;

  /// Opens or closes a sub-agent's report.
  final void Function(String row)? onToggleReport;

  @override
  State<ChatRow> createState() => _ChatRowState();
}

/// What one row reads of the handle it was given, read once per handle.
///
/// Everything here is a crossing into the client's own copy: the id, what kind
/// of row it is, its parts, its images, who sent it. They are asked for when
/// the handle is a new one and kept until another comes, so a frame that
/// redraws a row — a scroll, a theme change, a neighbour that grew — draws
/// what was already read rather than reading it again.
class _ChatRowState extends State<ChatRow> {
  String _id = '';
  String _role = '';
  List<rust.PartView> _parts = const [];
  List<rust.ImageRef> _images = const [];
  String? _sender;
  /// Who sent it, by name alone: the report header names the writer, where an
  /// answer names them and the time it came.
  String? _senderLabel;

  @override
  void initState() {
    super.initState();
    _readHandle();
  }

  @override
  void didUpdateWidget(ChatRow old) {
    super.didUpdateWidget(old);
    // The handle is the record and does not change between reads; what it
    // holds does, and this is what says the row was told so.
    if (old.read != widget.read) _readHandle();
  }

  void _readHandle() {
    final shape = widget.row.shape();
    if (shape == null) return;
    _id = shape.id;
    _role = shape.role;
    _parts = shape.parts;
    _images = shape.images;
    _sender = _senderLine(shape.sender);
    _senderLabel = shape.sender?.label();
  }

  @override
  Widget build(BuildContext context) {
    final ride = widget.ride;
    final hideSender = widget.hideSender;
    final onToggleThinking = widget.onToggleThinking;
    final onToggleTool = widget.onToggleTool;
    final onToggleReport = widget.onToggleReport;
    final theme = FluentTheme.of(context);
    final muted = theme.resources.textFillColorSecondary;
    final id = _id;
    final role = _role;
    final parts = _parts;
    final images = _images;
    final sender = _sender;

    if (role == 'notice') {
      return Padding(
        padding: const EdgeInsets.only(bottom: 24),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            for (final part in parts)
              RowPart(
                ride: ride,
                id: id,
                part: part,
                onToggleThinking: onToggleThinking,
                onToggleTool: onToggleTool,
              ),
          ],
        ),
      );
    }

    if (role == 'control') {
      final action = parts.isEmpty ? '' : (parts.first.action() ?? '');
      return Padding(
        padding: const EdgeInsets.only(bottom: 24),
        child: Center(
          child: Text(
            controlLabel(context.l10n, action),
            style: TextStyle(fontSize: 12.5, color: muted),
          ),
        ),
      );
    }

    if (role == 'report') {
      final name = _senderLabel ?? '';
      final text = parts
          .where((part) => part.kind() == 'text')
          .map((part) => part.text() ?? '')
          .join('\n')
          .trim();
      return Padding(
        padding: const EdgeInsets.only(bottom: 8),
        child: Disclosure(
          open: ride.reportOpen(id),
          onToggle: () {
            final toggle = onToggleReport;
            if (toggle == null) {
              ride.toggleReport(id);
            } else {
              toggle(id);
            }
          },
          header: [
            Icon(FluentIcons.robot, size: 14, color: muted),
            const SizedBox(width: 8),
            Text(
              context.l10n.reportProgress(name),
              style: const TextStyle(
                fontSize: 12.5,
                fontWeight: FontWeight.w600,
              ),
            ),
          ],
          body: SelectableText(
            text,
            style: TextStyle(fontSize: 13, height: 1.55, color: muted),
          ),
        ),
      );
    }

    if (role == 'user') {
      return Padding(
        padding: const EdgeInsets.only(bottom: 24),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.end,
          children: [
            if (sender != null && !hideSender)
              Padding(
                padding: const EdgeInsets.only(right: 4, bottom: 4),
                child: Text(
                  sender,
                  style: TextStyle(fontSize: 11, color: muted),
                ),
              ),
            // An attachment is its own slot above the message, square like
            // the one the composer takes it in: the text stays the text.
            if (images.isNotEmpty)
              Padding(
                padding: const EdgeInsets.only(bottom: 6),
                child: Wrap(
                  alignment: WrapAlignment.end,
                  spacing: 6,
                  runSpacing: 6,
                  children: [
                    for (var i = 0; i < images.length; i++)
                      ChatImage(
                        key: ValueKey('attachment:$i'),
                        ride: ride,
                        url: images[i].url(),
                        width: images[i].width(),
                        height: images[i].height(),
                        side: _attachmentSide,
                      ),
                  ],
                ),
              ),
            if (parts.isNotEmpty)
              LayoutBuilder(
                builder: (context, constraints) => ConstrainedBox(
                  constraints: BoxConstraints(
                    maxWidth: constraints.maxWidth * 0.78,
                  ),
                  child: Container(
                    decoration: BoxDecoration(
                      color: theme.resources.cardBackgroundFillColorDefault,
                      borderRadius: const BorderRadius.only(
                        topLeft: Radius.circular(10),
                        topRight: Radius.circular(10),
                        bottomRight: Radius.circular(4),
                        bottomLeft: Radius.circular(10),
                      ),
                    ),
                    padding: const EdgeInsets.symmetric(
                      horizontal: 13,
                      vertical: 9,
                    ),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        for (final part in parts)
                          RowPart(
                            ride: ride,
                            id: id,
                            part: part,
                                        onToggleThinking: onToggleThinking,
                            onToggleTool: onToggleTool,
                          ),
                      ],
                    ),
                  ),
                ),
              ),
          ],
        ),
      );
    }

    return Padding(
      padding: const EdgeInsets.only(bottom: 8),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        spacing: 8,
        children: [
          for (final part in parts)
            RowPart(
              ride: ride,
              id: id,
              part: part,
              onToggleThinking: onToggleThinking,
              onToggleTool: onToggleTool,
            ),
        ],
      ),
    );
  }
}

/// Who sent a message, as the screen writes it: the client's or the agent's
/// name, and when the message came.
String? _senderLine(rust.SenderRef? sender) {
  if (sender == null) return null;
  final label = sender.label();
  final stamp = shortTimeLabel(sender.sentAt());
  return stamp.isEmpty ? label : '$label · $stamp';
}
