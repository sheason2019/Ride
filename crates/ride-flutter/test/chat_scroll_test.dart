import 'dart:convert';
import 'dart:io';

import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter/rendering.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:ride_gui/app_state.dart';
import 'package:ride_gui/chat/chat_view.dart';
import 'package:ride_gui/l10n/l10n.dart';
import 'package:super_sliver_list/super_sliver_list.dart';

import 'support/view.dart';

/// Geometry probes for the chat's lazy list: what moves on screen when the
/// reader scrolls past a very long message, or when one arrives above them.
class _Probe extends FakeRide {
  /// Whether the body the test withholds has arrived.
  bool arrived = false;
}

String _long(int at, int lines) => [
  for (var line = 0; line < lines; line++)
    line == lines ~/ 2
        ? 'MARK-$at'
        : 'Long line $line of message $at, wide enough to wrap once or twice '
              'so the row is much taller than any screen.',
].join('\n');

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  _Probe chat({
    int messages = 400,
    int hugeAt = 200,
    int lines = 300,
    bool hugePending = false,
  }) {
    final ride = _Probe()
      ..agents = [
        {'id': 'a', 'name': 'Agent', 'status': 'idle'},
      ]
      ..selected = 'a'
      ..ready = true;
    final ids = [for (var at = 0; at < messages; at++) 'r$at'];
    ride.rowsForTest = ids;
    ride.live = {'started': true};
    for (final part in [
      {
        'kind': 'moved',
        'data': {'listing': true, 'rows': const <String>[]},
      },
      {'kind': 'live'},
    ]) {
      ride.handleEvent(
        jsonEncode({'type': 'step', 'step': part}),
      );
    }
    // Every row is drawn from the view the bridge shapes; the huge one may
    // be left out until the test says it arrived.
    FakeRow viewFor(String id) {
      final at = int.parse(id.substring(1));
      return rowOf({
        'id': id,
        'role': at.isEven ? 'user' : 'assistant',
        'parts': [
          {
            'kind': 'markdown',
            'text': at == hugeAt ? _long(at, lines) : 'Message $at',
          },
        ],
      });
    }

    for (var at = 0; at < messages; at++) {
      if (hugePending && at == hugeAt) continue;
      ride.views['r$at'] = viewFor('r$at');
    }
    return ride;
  }

  Widget app(Ride ride) {
    return FluentApp(
      localizationsDelegates: AppLocalizations.localizationsDelegates,
      supportedLocales: AppLocalizations.supportedLocales,
      home: ScaffoldPage(content: ChatView(ride: ride)),
    );
  }

  ScrollPosition positionOf(WidgetTester tester) {
    final scrollable = find.descendant(
      of: find.byType(SuperListView),
      matching: find.byType(Scrollable),
    );
    return tester.state<ScrollableState>(scrollable.first).position;
  }

  ({int index, double top})? topRow(WidgetTester tester) {
    RenderSliverMultiBoxAdaptor? rows;
    void visit(RenderObject object) {
      if (rows != null) return;
      if (object is RenderSliverMultiBoxAdaptor) {
        rows = object;
        return;
      }
      object.visitChildren(visit);
    }

    visit(tester.renderObject(find.byType(SuperListView)));
    if (rows == null) return null;
    final pixels = positionOf(tester).pixels;
    var child = rows!.firstChild;
    if (child == null) return null;
    while (true) {
      final next = rows!.childAfter(child!);
      if (next == null) break;
      final data = next.parentData! as SliverMultiBoxAdaptorParentData;
      if ((data.layoutOffset ?? 0) > pixels) break;
      child = next;
    }
    final data = child.parentData! as SliverMultiBoxAdaptorParentData;
    return (
      index: rows!.indexOf(child),
      top: (data.layoutOffset ?? 0) - pixels,
    );
  }

  /// The documented answer that made the scroll jump: a message dense with
  /// headings, quotes, lists and fenced code, read past on screen.
  testWidgets('scrolling past the documentation answer', (tester) async {
    final text = File('test/fixtures/long_markdown.md').readAsStringSync();
    final ride = chat(messages: 40, hugeAt: 20, lines: 1);
    ride.views['r20'] = rowOf({
      'id': 'r20',
      'role': 'assistant',
      'parts': [
        {'kind': 'markdown', 'text': text},
      ],
    });
    await tester.pumpWidget(app(ride));
    await tester.pumpAndSettle();

    // Past the row and a little beyond it on both sides.
    for (var step = 0; step < 120; step++) {
      await tester.drag(find.byType(SuperListView), const Offset(0, 120));
      await tester.pump();
      await tester.pump();
      if (positionOf(tester).pixels <= 0.5) break;
    }
  });

  /// A body arriving for a row above the reader must not move what is read.
  testWidgets('a long body arriving above the reader moves nothing', (
    tester,
  ) async {
    final ride = chat(messages: 80, hugeAt: 30, hugePending: true);
    await tester.pumpWidget(app(ride));
    await tester.pumpAndSettle();

    for (var step = 0; step < 120; step++) {
      final top = topRow(tester);
      if (top != null && top.index <= 40) break;
      await tester.drag(find.byType(SuperListView), const Offset(0, 120));
      await tester.pump();
      await tester.pump();
    }
    final before = tester.getTopLeft(find.text('Message 40')).dy;
    final pixels = positionOf(tester).pixels;

    // The body arrives: the row is read again, and it is a very long message
    // above what is read.
    ride.arrived = true;
    ride.views['r30'] = rowOf({
      'id': 'r30',
      'role': 'user',
      'parts': [
        {'kind': 'markdown', 'text': _long(30, 300)},
      ],
    });
    ride.notifyListeners();
    await tester.pump();
    await tester.pumpAndSettle();

    expect(
      tester.getTopLeft(find.text('Message 40')).dy,
      closeTo(before, 0.5),
      reason:
          'read at ${pixels.toStringAsFixed(1)}, now '
          '${positionOf(tester).pixels.toStringAsFixed(1)}',
    );
  });
}
