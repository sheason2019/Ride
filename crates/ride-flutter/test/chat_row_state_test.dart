import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:ride_gui/chat/chat_row.dart';
import 'package:ride_gui/src/rust/api.dart' as rust;

import 'support/view.dart';

/// A handle that says how often each of its fields was asked for: reading a
/// field crosses into the client's own copy, and a row that asked again on
/// every frame read what it already held.
class CountingRow extends FakeRow {
  CountingRow({required super.rowId, super.rowRole});

  int ids = 0;
  int roles = 0;
  int partCalls = 0;
  int imageCalls = 0;
  int senderCalls = 0;

  @override
  String id() {
    ids++;
    return super.id();
  }

  @override
  String role() {
    roles++;
    return super.role();
  }

  @override
  List<rust.PartView> parts() {
    partCalls++;
    return super.parts();
  }

  @override
  List<rust.ImageRef> images() {
    imageCalls++;
    return super.images();
  }

  @override
  rust.SenderRef? sender() {
    senderCalls++;
    return super.sender();
  }
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  Widget page(FakeRide ride, rust.RowView row, {int read = 0}) => FluentApp(
    theme: FluentThemeData.light(),
    home: ScaffoldPage(
      content: ChatRow(
        ride: ride,
        row: row,
        read: read,
        onToggleThinking: (_, _) {},
        onToggleTool: (_, _) {},
        onToggleReport: (_) {},
      ),
    ),
  );

  testWidgets('a row reads its handle once, not once per frame', (
    tester,
  ) async {
    final ride = FakeRide()
      ..agents = [
        {'id': 'a', 'name': 'Agent'},
      ]
      ..selected = 'a'
      ..ready = true;
    final row = CountingRow(rowId: 'r1');

    await tester.pumpWidget(page(ride, row));
    await tester.pumpAndSettle();
    final afterFirst = (
      ids: row.ids,
      roles: row.roles,
      parts: row.partCalls,
      images: row.imageCalls,
      sender: row.senderCalls,
    );
    expect(afterFirst.ids, 1, reason: 'the id is read once');

    // Frames that draw the same row again — a scroll, a neighbour that grew,
    // a theme change — are frames that draw what was already read.
    for (var at = 0; at < 5; at++) {
      await tester.pump(const Duration(milliseconds: 16));
    }
    await tester.pumpWidget(page(ride, row));
    await tester.pumpAndSettle();

    expect(
      (
        ids: row.ids,
        roles: row.roles,
        parts: row.partCalls,
        images: row.imageCalls,
        sender: row.senderCalls,
      ),
      afterFirst,
      reason: 'a redrawn row asked its handle for nothing new',
    );
  });

  /// The handle is the record and never changes: what says a row was read
  /// again is the row being told it moved.
  testWidgets('a row told it moved is read again', (tester) async {
    final ride = FakeRide()
      ..agents = [
        {'id': 'a', 'name': 'Agent'},
      ]
      ..selected = 'a'
      ..ready = true;
    final row = CountingRow(rowId: 'r1');

    await tester.pumpWidget(page(ride, row));
    await tester.pumpAndSettle();
    expect(row.ids, 1);

    await tester.pumpWidget(page(ride, row, read: 1));
    await tester.pumpAndSettle();
    expect(row.ids, 2, reason: 'the row that moved is read');
  });
}
