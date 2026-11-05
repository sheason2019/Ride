import 'dart:async';

import 'package:fluent_ui/fluent_ui.dart';

import '../app_state.dart';
import '../src/rust/api.dart' as rust;
import 'chat_row.dart';

/// One row of the timeline, drawn from the handle Rust gives it.
///
/// The handle is the record: it shapes the row when it is asked, and it says
/// when to ask — the record's own map is what is watched, so an answer taking
/// sixty writes a second wakes that answer and no other row. Nothing here
/// compares what it drew against what it drew last: a row is read when it is
/// built and when its handle says it moved, and a frame that changes nothing
/// reads nothing.
class RecordRow extends StatefulWidget {
  const RecordRow({
    super.key,
    required this.ride,
    required this.id,
    required this.index,
    required this.hideSender,
    required this.onToggleThinking,
    required this.onToggleTool,
    required this.onToggleReport,
  });

  final Ride ride;
  final String id;
  final int index;
  final bool hideSender;
  final void Function(String row, int block) onToggleThinking;
  final void Function(String row, String call) onToggleTool;
  final void Function(String row) onToggleReport;

  @override
  State<RecordRow> createState() => _RecordRowState();
}

class _RecordRowState extends State<RecordRow> {
  /// The handle on this row's record, and the watch on it.
  rust.RowView? _handle;
  StreamSubscription<void>? _watch;

  /// Whether this row is the answer being written, which is the one row that
  /// follows the tokens as they land.
  bool _listening = false;

  /// How many times this row has been told it moved.
  ///
  /// The handle is the same object throughout, so the widget handed down is
  /// the same one too: without a number that changes, `ChatRow` is an equal
  /// widget and its state is kept — which is right, but it has to be told to
  /// read again. This is that telling.
  int _reads = 0;

  @override
  void initState() {
    super.initState();
    // The handle is taken before the first frame draws, so the row listens
    // from the moment it exists: a token that lands between the build and the
    // listen is a token drawn late.
    _open();
  }

  @override
  void dispose() {
    // The stream goes when the row does: the sink is what keeps the watch
    // alive on the other side, and a row that left the list has nobody to
    // tell.
    _watch?.cancel();
    _watch = null;
    _listen(false);
    super.dispose();
  }

  /// Follows the streamed tokens while this row is the one being written.
  ///
  /// The watch on the record says the same thing a moment later, and a token
  /// is worth drawing now: a frame that shows the answer growing as it is
  /// written is the point of streaming it.
  void _listen(bool streaming) {
    if (streaming == _listening) return;
    _listening = streaming;
    if (streaming) {
      widget.ride.streamed.addListener(_tick);
    } else {
      widget.ride.streamed.removeListener(_tick);
    }
  }

  /// A token moved the answer: this row reads itself again in this frame.
  void _tick() {
    if (mounted) setState(() => _reads++);
  }

  @override
  void didUpdateWidget(RecordRow old) {
    super.didUpdateWidget(old);
    // A row that is now a different record is a different handle.
    if (old.id != widget.id) _open();
  }

  /// Takes the handle for this row and starts listening to it.
  void _open() {
    _watch?.cancel();
    _watch = null;
    final handle = widget.ride.rowView(widget.index);
    _handle = handle;
    if (handle == null) return;
    _watch = handle.watch().listen((_) {
      if (mounted) setState(() => _reads++);
    });
  }

  @override
  Widget build(BuildContext context) {
    _listen(widget.ride.streamingId == widget.id);
    // The handle is taken when the row is built if it was not available when
    // the row was made: a list builds its rows as it lays them out, and the
    // copy's listing is what says which record each place holds.
    if (_handle == null) _open();
    final handle = _handle;
    if (handle == null) return const SizedBox.shrink();
    return ChatRow(
      ride: widget.ride,
      row: handle,
      read: _reads,
      hideSender: widget.hideSender,
      onToggleThinking: widget.onToggleThinking,
      onToggleTool: widget.onToggleTool,
      onToggleReport: widget.onToggleReport,
    );
  }
}
