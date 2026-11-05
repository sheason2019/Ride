import 'package:fluent_ui/fluent_ui.dart';

import '../app_state.dart';
import '../src/rust/api.dart' as rust;
import 'chat_row.dart';

/// One row of the timeline, drawn from the handle Rust shapes: the view is
/// read again only when the stream says the row moved, and let go when the
/// widget leaves the list's cache.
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
  rust.RowView? _view;

  /// Whether this row is the answer being written. Only that row listens for
  /// tokens: a streamed write costs the answer, and no other row is even
  /// woken to find out it did not move.
  bool _listening = false;

  @override
  void dispose() {
    _listen(false);
    super.dispose();
  }

  /// Follows the streamed tokens while this row is the one being written.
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
    if (mounted) setState(() {});
  }

  /// The listing the view was read against: when it changes, every row's
  /// place may have moved.
  int _reading = -1;

  /// What this widget last drew beside the view: a row that comes back
  /// identical is not built again.
  rust.RowView? _drawnRow;
  bool _drawnHiding = false;
  String? _drawnSelected;
  String? _drawnWaiting;
  int _drawnFold = -1;
  Widget? _drawn;

  @override
  Widget build(BuildContext context) {
    final ride = widget.ride;
    _listen(ride.streamingId == widget.id);
    if (_view == null ||
        _reading != ride.listingRevision ||
        ride.takeMoved(widget.id)) {
      _view = ride.rowView(widget.index);
      _reading = ride.listingRevision;
    }
    final row = _view;
    if (row == null) return const SizedBox.shrink();
    final drawn = _drawn;
    if (drawn != null &&
        identical(row, _drawnRow) &&
        widget.hideSender == _drawnHiding &&
        ride.selected == _drawnSelected &&
        ride.waiting == _drawnWaiting &&
        ride.foldRevision == _drawnFold) {
      return drawn;
    }
    _drawnRow = row;
    _drawnHiding = widget.hideSender;
    _drawnSelected = ride.selected;
    _drawnWaiting = ride.waiting;
    _drawnFold = ride.foldRevision;
    return _drawn = ChatRow(
      ride: ride,
      row: row,
      hideSender: widget.hideSender,
      onToggleThinking: widget.onToggleThinking,
      onToggleTool: widget.onToggleTool,
      onToggleReport: widget.onToggleReport,
    );
  }
}
