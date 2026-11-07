import 'dart:async';

import 'package:ride_gui/app_state.dart';
import 'package:ride_gui/src/rust/api.dart' as rust;

/// The rows a screen draws, as a test writes them: the bridge's opaque view
/// model only ever hands out getters, so a fake is the document.
class FakeImage implements rust.ImageRef {
  FakeImage(this.imageUrl, {this._width, this._height});

  final String imageUrl;
  final int? _width;
  final int? _height;

  @override
  String url() => imageUrl;

  @override
  int? width() => _width;

  @override
  int? height() => _height;

  @override
  void dispose() {}

  @override
  bool get isDisposed => false;
}

class FakeSender implements rust.SenderRef {
  const FakeSender(this.senderLabel, {this.sent});

  final String senderLabel;
  final String? sent;

  @override
  String label() => senderLabel;

  @override
  String? sentAt() => sent;

  @override
  void dispose() {}

  @override
  bool get isDisposed => false;
}

/// One part of a row, with only the fields a test names.
class FakePart implements rust.PartView {
  const FakePart({
    this.partKind = 'markdown',
    this.partText,
    this.partName,
    this.partAvatar,
    this.partBlock,
    this.partEnded = false,
    this.partStartedAt,
    this.partEndedAt,
    this.partCall,
    this.partOutput,
    this.partStderr,
    this.partVerb,
    this.partCategory,
    this.partTarget,
    this.partLocation,
    this.partTag,
    this.partArguments,
    this.partExitCode,
    this.partCut = false,
    this.partReferenceImages = 0,
    this.partUnfinished = false,
    this.partElapsedMs,
    this.partRunning = false,
    this.partSince,
    this.partUrl,
    this.partAlt,
    this.partWidth,
    this.partHeight,
    this.partSize,
    this.partQuestions,
    this.partPending = false,
    this.partOutcome,
    this.partAnswers,
    this.partSizes,
    this.partAction,
    this.partNotice,
    this.partFailed = false,
  });

  final String partKind;
  final String? partText;
  final String? partName;
  final String? partAvatar;
  final int? partBlock;
  final bool partEnded;
  final String? partStartedAt;
  final String? partEndedAt;
  final String? partCall;
  final String? partOutput;
  final String? partStderr;
  final String? partVerb;
  final String? partCategory;
  final String? partTarget;
  final String? partLocation;
  final String? partTag;
  final String? partArguments;
  final int? partExitCode;
  final bool partCut;
  final int partReferenceImages;
  final bool partUnfinished;
  final int? partElapsedMs;
  final bool partRunning;
  final String? partSince;
  final String? partUrl;
  final String? partAlt;
  final int? partWidth;
  final int? partHeight;
  final BigInt? partSize;
  final Object? partQuestions;
  final bool partPending;
  final String? partOutcome;
  final Object? partAnswers;
  final Object? partSizes;
  final String? partAction;
  final String? partNotice;
  final bool partFailed;

  @override
  String kind() => partKind;

  @override
  String? text() => partText;

  @override
  String? name() => partName;

  @override
  String? avatar() => partAvatar;

  @override
  int? block() => partBlock;

  @override

  @override
  bool ended() => partEnded;

  @override
  String? startedAt() => partStartedAt;

  @override
  String? endedAt() => partEndedAt;

  @override
  String? call() => partCall;

  @override
  String? output() => partOutput;

  @override
  String? stderr() => partStderr;

  @override
  String? verb() => partVerb;

  @override
  String? category() => partCategory;

  @override
  String? target() => partTarget;

  @override
  String? location() => partLocation;

  @override
  String? tag() => partTag;

  @override
  String? arguments() => partArguments;

  @override
  int? exitCode() => partExitCode;

  @override
  bool cut() => partCut;

  @override
  int referenceImages() => partReferenceImages;

  @override
  bool unfinished() => partUnfinished;

  @override
  int? elapsedMs() => partElapsedMs;

  @override
  bool running() => partRunning;

  @override
  String? since() => partSince;

  @override
  String? url() => partUrl;

  @override
  String? alt() => partAlt;

  @override
  int? width() => partWidth;

  @override
  int? height() => partHeight;

  @override
  BigInt? size() => partSize;

  @override
  Object? questions() => partQuestions;

  @override
  bool pending() => partPending;

  @override
  String? outcome() => partOutcome;

  @override
  Object? answers() => partAnswers;

  @override
  Object? sizes() => partSizes;

  @override
  String? action() => partAction;

  @override
  String? notice() => partNotice;

  @override
  bool failed() => partFailed;

  @override
  void dispose() {}

  @override
  bool get isDisposed => false;
}

class FakeRow implements rust.RowView {
  FakeRow({
    required this.rowId,
    this.rowRole = 'assistant',
    this.rowSender,
    this._images = const [],
    this._parts = const [],
  });

  final String rowId;
  final String rowRole;
  final rust.SenderRef? rowSender;
  final List<rust.ImageRef> _images;
  final List<rust.PartView> _parts;

  @override
  String id() => rowId;

  @override
  String role() => rowRole;

  @override
  rust.SenderRef? sender() => rowSender;

  @override
  List<rust.ImageRef> images() => _images;

  @override
  List<rust.PartView> parts() => _parts;

  @override
  rust.RowShape? shape() => rust.RowShape(
    id: rowId,
    role: rowRole,
    sender: rowSender,
    images: _images,
    parts: _parts,
  );

  @override
  void dispose() {}

  @override
  bool get isDisposed => false;

  /// A row a test draws is not watched: nothing writes its document here, and
  /// what replaces its view is what marks it changed. The stream opens, says
  /// nothing, and closes when the row does.
  @override
  Stream<void> watch() => const Stream<void>.empty();
}

/// A part as a test writes it, in the keys the row model used to carry.
FakePart partOf(Map<String, dynamic> part) {
  final since = part['since'];
  return FakePart(
    partKind: '${part['kind'] ?? 'markdown'}',
    partText: part['text'] as String?,
    partName: part['name'] as String?,
    partAvatar: part['avatar'] as String?,
    partBlock: (part['block'] as num?)?.toInt(),
    partEnded: part['ended'] == true,
    partStartedAt:
        part['started_at'] as String? ?? part['thinking_started_at'] as String?,
    partEndedAt:
        part['ended_at'] as String? ?? part['thinking_ended_at'] as String?,
    partCall: part['call'] as String?,
    partOutput: part['output'] as String?,
    partStderr: part['stderr'] as String?,
    partVerb: part['verb'] as String?,
    partCategory: part['category'] as String?,
    partTarget: part['target'] as String?,
    partLocation: part['location'] as String?,
    partTag: part['tag'] as String?,
    partArguments: part['arguments'] as String?,
    partExitCode: (part['exit_code'] as num?)?.toInt(),
    partCut: part['cut'] == true,
    partReferenceImages: (part['reference_images'] as num?)?.toInt() ?? 0,
    partUnfinished: part['unfinished'] == true,
    partElapsedMs: (part['elapsed_ms'] as num?)?.toInt(),
    partRunning: part['running'] == true,
    partSince: since is DateTime
        ? since.toUtc().toIso8601String()
        : since as String?,
    partUrl: part['url'] as String?,
    partAlt: part['alt'] as String?,
    partWidth: (part['width'] as num?)?.toInt(),
    partHeight: (part['height'] as num?)?.toInt(),
    partSize: part['size'] is num ? BigInt.from(part['size'] as num) : null,
    partQuestions: part['questions'],
    partPending: part['pending'] == true,
    partOutcome: part['outcome'] as String?,
    partAnswers: part['answers'],
    partSizes: part['sizes'],
    partAction: part['action'] as String?,
    partNotice: part['notice'] as String?,
    partFailed: part['failed'] == true,
  );
}

/// A row as a test writes it: its id, role, parts, images and sender.
FakeRow rowOf(Map<String, dynamic> row) {
  final images = (row['images'] as List?) ?? const [];
  final parts = (row['parts'] as List?) ?? const [];
  final sender = row['sender'];
  return FakeRow(
    rowId: '${row['id'] ?? 'r0'}',
    rowRole: '${row['role'] ?? 'assistant'}',
    images: [
      for (final image in images)
        if (image is Map)
          FakeImage(
            '${image['url']}',
            width: (image['width'] as num?)?.toInt(),
            height: (image['height'] as num?)?.toInt(),
          )
        else
          FakeImage('$image'),
    ],
    parts: [
      for (final part in parts) partOf((part as Map).cast<String, dynamic>()),
    ],
    rowSender: sender is Map
        ? FakeSender(
            '${sender['label'] ?? ''}',
            sent: sender['sent_at'] as String?,
          )
        : sender is String
        ? FakeSender(sender)
        : null,
  );
}

/// A screen whose rows are the fakes a test writes, read without a bridge.
///
/// A row is read again when the test says it changed, which is what the client
/// does: writing a view into [views] marks that row, and the one row that
/// reads the mark takes it. Nothing else marks anything, so a frame that
/// changes no row reads none — the same as the screen it stands in for. A fake
/// that answered "moved" to everything made every frame read every row, and a
/// test measuring what a frame costs then measured the fake.
class FakeRide extends Ride {
  final Map<String, FakeRow> views = {};

  /// A view written here is a row that moved: the row watching it is told, as
  /// the document tells the one row whose record it wrote.
  void draw(String id, FakeRow view) {
    views[id] = view;
    _watchers[id]?.add(null);
  }

  /// Replaces a row's view without telling anyone — what a test does when it
  /// wants the screen to keep what it drew.
  void hold(String id, FakeRow view) => views[id] = view;

  /// The rows being watched, by id: one row each, as the document has.
  final Map<String, StreamController<void>> _watchers = {};

  /// The handles handed out, by row id: the screen keeps the one it was
  /// given, so a second one here would be a second watch on the same row.
  final Map<String, _WatchedRow> _handles = {};

  /// The id at `at`, as a test laid the rows out.
  String? rowIdAt(int at) {
    final rows = rowsForTest;
    return at >= 0 && at < rows.length ? rows[at] : null;
  }

  @override
  rust.RowView? rowView(int index) {
    final id = rowIdAt(index);
    if (id == null) return null;
    if (views[id] == null) return null;
    return _handles.putIfAbsent(
      id,
      () => _WatchedRow(id, this, _controllerFor(id)),
    );
  }

  StreamController<void> _controllerFor(String id) {
    return _watchers.putIfAbsent(
      id,
      () => StreamController<void>.broadcast(
        onCancel: () => _watchers.remove(id),
      ),
    );
  }
}

/// A row a test writes, watched: the stream is the row's own, and what is
/// drawn is whatever the test last wrote under that id.
class _WatchedRow implements rust.RowView {
  _WatchedRow(this._id, this._ride, this._wakes);

  final String _id;
  final FakeRide _ride;
  final StreamController<void> _wakes;

  FakeRow get _held => _ride.views[_id]!;

  @override
  String id() => _id;

  @override
  List<rust.ImageRef> images() => _held.images();

  @override
  List<rust.PartView> parts() => _held.parts();

  @override
  String role() => _held.role();

  @override
  rust.SenderRef? sender() => _held.sender();

  @override
  rust.RowShape? shape() => _held.shape();

  @override
  Stream<void> watch() => _wakes.stream;

  @override
  void dispose() {}

  @override
  bool get isDisposed => false;
}
