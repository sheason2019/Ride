import 'dart:convert';

import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:ride_gui/app_state.dart';
import 'package:ride_gui/chat/chat_row.dart';
import 'package:ride_gui/chat/chat_view.dart';
import 'package:ride_gui/l10n/l10n.dart';
import 'package:super_sliver_list/super_sliver_list.dart';

import 'support/view.dart';

/// A conversation whose rows the bridge never answers: what a client that
/// cannot read a row draws.
class _Hanging extends FakeRide {
  _Hanging(int messages) {
    agents = [
      {'id': 'a', 'name': 'Agent'},
    ];
    selected = 'a';
    started = true;
    for (var at = 0; at < messages; at++) {
      rowsForTest = [...rowsForTest, 'r$at'];
    }
  }
}

/// A conversation with one expandable thinking block, toggled without the
/// bridge: the list only has to anchor the row's top.
class _ThinkingRide extends FakeRide {
  _ThinkingRide(int messages, {int thinkingAt = 50}) {
    agents = [
      {'id': 'a', 'name': 'Agent'},
    ];
    selected = 'a';
    started = true;
    for (var at = 0; at < messages; at++) {
      final id = 'r$at';
      rowsForTest = [...rowsForTest, id];
      views[id] = _view(at, thinkingAt);
    }
  }

  static final _thought = List.filled(
    40,
    'Thought '.padRight(40, '.'),
  ).join('\n');

  /// A row whose thought leaves whole, as the document does: what is on show
  /// is not the row's to say.
  static FakeRow _view(int at, int thinkingAt) {
    return rowOf({
      'id': 'r$at',
      'role': 'assistant',
      'parts': [
        if (at == thinkingAt)
          {'kind': 'thinking', 'block': 0, 'text': _thought},
        {'kind': 'markdown', 'text': 'Message $at'},
      ],
    });
  }
}

/// A conversation with one tool call, toggled without the bridge: the list
/// holds the row's top exactly as it does for a thought.
class _ToolRide extends FakeRide {
  _ToolRide(int messages, {int lines = 40}) : _toolAt = 59 {
    output = List.filled(lines, 'Line of output.').join('\n');
    agents = [
      {'id': 'a', 'name': 'Agent'},
    ];
    selected = 'a';
    started = true;
    for (var at = 0; at < messages; at++) {
      final id = 'r$at';
      rowsForTest = [...rowsForTest, id];
      views[id] = _view(at, _toolAt, output);
    }
  }

  final int _toolAt;
  late final String output;

  /// A row whose call carries its answer whether or not it is unfolded: the
  /// document holds it, and the fold is the screen's.
  static FakeRow _view(int at, int toolAt, String output) {
    return rowOf({
      'id': 'r$at',
      'role': 'assistant',
      'parts': [
        if (at == toolAt)
          {
            'kind': 'tool',
            'name': 'bash',
            'verb': 'run',
            'category': 'plain',
            'target': 'ls',
            'arguments': 'ls',
            'call': 'c$at',
            'output': output,
          },
        {'kind': 'markdown', 'text': 'Message $at'},
      ],
    });
  }

  final Set<String> _open = {};

  @override
  bool toolOpen(String row, String call) => _open.contains(row);

  @override
  void toggleTool(String row, String call) {
    final at = int.tryParse(row.substring(1));
    if (at == null) return;
    final open = !_open.remove(row);
    if (open) _open.add(row);
    draw(row, _view(at, _toolAt, output));
    notifyListeners();
  }
}

/// A conversation where opening the tool also makes a block above it taller:
/// the list shifts the tool row while laying it out, the case a disclosure's
/// anchor has to correct before the frame is painted.
class _ShiftRide extends FakeRide {
  _ShiftRide(int messages) : _toolAt = messages - 1 {
    agents = [
      {'id': 'a', 'name': 'Agent'},
    ];
    selected = 'a';
    started = true;
    for (var at = 0; at < messages; at++) {
      final id = 'r$at';
      rowsForTest = [...rowsForTest, id];
      views[id] = _row(at, open: false);
    }
  }

  final int _toolAt;
  bool open = false;

  static final _grow = List.filled(12, 'A line that arrived above.').join('\n');

  FakeRow _row(int at, {required bool open}) {
    return rowOf({
      'id': 'r$at',
      'role': 'assistant',
      'parts': [
        if (at == _toolAt - 1)
          {'kind': 'markdown', 'text': open ? _grow : 'Above'},
        if (at == _toolAt)
          {
            'kind': 'tool',
            'name': 'bash',
            'verb': 'run',
            'category': 'plain',
            'target': 'video',
            'arguments': '{\n  "video_url": "https://example.com/a.mp4"\n}',
            'call': 'c1',
            'output': open ? List.filled(40, 'output').join('\n') : null,
          },
        {'kind': 'markdown', 'text': 'Message $at'},
      ],
    });
  }

  @override
  bool toolOpen(String row, String call) => open;

  @override
  void toggleTool(String row, String call) {
    open = !open;
    for (var at = 0; at < rowCount; at++) {
      final id = rowIdAt(at);
      if (id != null) draw(id, _row(at, open: open));
    }
    notifyListeners();
  }
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  /// The parts a screen used to come in, one at a time and in order.
  void state(Ride ride, Map<String, dynamic> screen) {
    void part(String kind, Map<String, dynamic> data) {
      ride.handleEvent(
        jsonEncode({
          'type': 'step',
          'step': {'kind': kind, 'data': data},
        }),
      );
    }

    // The listing and the live state live in the copy the client holds; a
    // part only says which half moved.
    ride.rowsForTest = ((screen['ids'] as List?) ?? const []).cast<String>();
    ride.live = {
      'inbox': screen['inbox'] ?? const [],
      'questions': screen['questions'] ?? const [],
      'calls_revision': screen['calls_revision'] ?? '',
      'started': screen['started'] ?? ((screen['ids'] as List?)?.isNotEmpty ?? false),
    };
    final writing = (screen['writing'] as Map?)?['id'];
    part('moved', {
      'listing': (screen['ids'] as List?)?.length ?? 0,
      if (writing != null) 'writing': '$writing',
    });
    part('live', const {});
  }

  FakeRow plainRow(String id, String text, {String role = 'assistant'}) {
    return rowOf({
      'id': id,
      'role': role,
      'parts': [
        {'kind': 'markdown', 'text': text},
      ],
    });
  }

  FakeRide chat(int messages) {
    final ride = FakeRide()
      ..agents = [
        {'id': 'a', 'name': 'Agent'},
      ]
      ..selected = 'a'
      ..ready = true;
    final ids = [for (var at = 0; at < messages; at++) 'r$at'];
    state(ride, {'ids': ids});
    for (var at = 0; at < messages; at++) {
      ride.views['r$at'] = plainRow('r$at', 'Message $at');
    }
    return ride;
  }

  Widget app(Ride ride) {
    return FluentApp(
      localizationsDelegates: AppLocalizations.localizationsDelegates,
      supportedLocales: AppLocalizations.supportedLocales,
      home: ScaffoldPage(
        content: ListenableBuilder(
          listenable: ride,
          builder: (context, _) => ChatView(ride: ride),
        ),
      ),
    );
  }

  Opacity opacityOf(WidgetTester tester) {
    return tester.widget<Opacity>(
      find.ancestor(
        of: find.byType(SuperListView),
        matching: find.byType(Opacity),
      ),
    );
  }

  ScrollPosition positionOf(WidgetTester tester) {
    final scrollable = find.descendant(
      of: find.byType(SuperListView),
      matching: find.byType(Scrollable),
    );
    return tester.state<ScrollableState>(scrollable.first).position;
  }

  void append(FakeRide ride, int at) {
    final id = 'r$at';
    ride.rowsForTest = [...ride.rowsForTest, id];
    ride.views[id] = plainRow(id, 'Message $at');
  }

  testWidgets('the chat lists its messages oldest first', (tester) async {
    final ride = chat(2);

    await tester.pumpWidget(app(ride));
    await tester.pumpAndSettle();

    expect(find.text('Message 0'), findsOneWidget);
    expect(find.text('Message 1'), findsOneWidget);
    expect(
      tester.getTopLeft(find.text('Message 0')).dy,
      lessThan(tester.getTopLeft(find.text('Message 1')).dy),
    );
  });

  testWidgets('a long conversation opens at its end', (tester) async {
    final ride = chat(60);
    await tester.pumpWidget(app(ride));
    await tester.pumpAndSettle();

    final position = positionOf(tester);
    expect(position.maxScrollExtent, greaterThan(0));
    expect(position.pixels, closeTo(position.maxScrollExtent, 0.5));
    expect(find.text('Message 59'), findsOneWidget);
    expect(find.text('Message 0'), findsNothing);
  });

  testWidgets('a conversation of uneven rows opens at its last message', (
    tester,
  ) async {
    final ride = FakeRide()
      ..agents = [
        {'id': 'a', 'name': 'Agent'},
      ]
      ..selected = 'a'
      ..started = true;
    for (var at = 0; at < 60; at++) {
      final id = 'r$at';
      ride.rowsForTest = [...ride.rowsForTest, id];
      ride.views[id] = plainRow(
        id,
        at < 50 ? 'Message $at' : 'Message $at\n${'A tall row.\n' * 40}',
      );
    }
    await tester.pumpWidget(app(ride));
    await tester.pumpAndSettle();

    final position = positionOf(tester);
    expect(
      find.textContaining('Message 59', findRichText: true),
      findsOneWidget,
    );
    expect(position.extentAfter, lessThanOrEqualTo(8));
    expect(find.text('Message 0'), findsNothing);
  });

  testWidgets('a reader can scroll up a long conversation and stay there', (
    tester,
  ) async {
    final ride = chat(60);
    await tester.pumpWidget(app(ride));
    await tester.pumpAndSettle();

    final position = positionOf(tester);
    final bottom = position.pixels;
    await tester.drag(find.byType(SuperListView), const Offset(0, 500));
    await tester.pumpAndSettle();

    expect(position.pixels, lessThan(bottom - 400));
    final reading = position.pixels;
    await tester.pump(const Duration(seconds: 1));
    expect(position.pixels, reading);
  });

  testWidgets('opening and closing a thinking block keeps it in place', (
    tester,
  ) async {
    final ride = _ThinkingRide(60);
    await tester.pumpWidget(app(ride));
    await tester.pumpAndSettle();

    final header = find.byIcon(FluentIcons.lightbulb);
    for (var at = 0; at < 12 && header.evaluate().isEmpty; at++) {
      await tester.drag(find.byType(SuperListView), const Offset(0, 300));
      await tester.pumpAndSettle();
    }
    expect(header, findsOneWidget);
    await tester.ensureVisible(header);
    await tester.pumpAndSettle();
    final top = tester.getTopLeft(header).dy;
    final closedOffset = positionOf(tester).pixels;
    expect(closedOffset, greaterThan(8));

    await tester.tap(header);
    await tester.pumpAndSettle();
    expect(find.textContaining('Thought', findRichText: true), findsOneWidget);
    expect(tester.getTopLeft(header).dy, closeTo(top, 1.5));
    expect(positionOf(tester).pixels, closedOffset);

    final openedTop = tester.getTopLeft(header).dy;
    final openedOffset = positionOf(tester).pixels;
    await tester.tap(header);
    await tester.pumpAndSettle();
    expect(tester.getTopLeft(header).dy, closeTo(openedTop, 1.5));
    expect(positionOf(tester).pixels, openedOffset);
  });

  testWidgets('a thinking block at the end keeps its place', (tester) async {
    final ride = _ThinkingRide(60, thinkingAt: 59);
    await tester.pumpWidget(app(ride));
    await tester.pumpAndSettle();

    final header = find.byIcon(FluentIcons.lightbulb);
    expect(header, findsOneWidget);
    final top = tester.getTopLeft(header).dy;
    final offset = positionOf(tester).pixels;
    expect(positionOf(tester).extentAfter, lessThanOrEqualTo(8));

    await tester.tap(header);
    await tester.pumpAndSettle();
    expect(tester.getTopLeft(header).dy, closeTo(top, 1.5));
    expect(positionOf(tester).pixels, offset);
    expect(ride.chatAtEnd, isFalse);

    await tester.tap(header);
    await tester.pumpAndSettle();
    expect(tester.getTopLeft(header).dy, closeTo(top, 1.5));
    expect(positionOf(tester).pixels, offset);
  });

  testWidgets('opening a tool call keeps it in place', (tester) async {
    final ride = _ToolRide(60);
    await tester.pumpWidget(app(ride));
    await tester.pumpAndSettle();

    final header = find.byIcon(FluentIcons.command_prompt);
    expect(header, findsOneWidget);
    final top = tester.getTopLeft(header).dy;
    final offset = positionOf(tester).pixels;
    expect(positionOf(tester).extentAfter, lessThanOrEqualTo(8));

    await tester.tap(header);
    await tester.pumpAndSettle();
    expect(find.text(ride.output), findsOneWidget);
    expect(tester.getTopLeft(header).dy, closeTo(top, 1.5));
    expect(positionOf(tester).pixels, offset);

    await tester.tap(header);
    await tester.pumpAndSettle();
    expect(find.text(ride.output), findsNothing);
    expect(tester.getTopLeft(header).dy, closeTo(top, 1.5));
    expect(positionOf(tester).pixels, offset);
  });

  testWidgets('a very tall tool call opens and closes in place', (
    tester,
  ) async {
    final ride = _ToolRide(60, lines: 300);
    await tester.pumpWidget(app(ride));
    await tester.pumpAndSettle();

    final header = find.byIcon(FluentIcons.command_prompt);
    expect(header, findsOneWidget);
    final top = tester.getTopLeft(header).dy;
    final offset = positionOf(tester).pixels;
    expect(positionOf(tester).extentAfter, lessThanOrEqualTo(8));

    await tester.tap(header);
    await tester.pumpAndSettle();
    expect(ride.output.isNotEmpty, isTrue);
    expect(tester.getTopLeft(header).dy, closeTo(top, 1.5));
    expect(positionOf(tester).pixels, offset);

    await tester.tap(header);
    await tester.pumpAndSettle();
    expect(tester.getTopLeft(header).dy, closeTo(top, 1.5));
    expect(positionOf(tester).pixels, offset);
  });

  testWidgets('a disclosure stays put when a block above it grows', (
    tester,
  ) async {
    final ride = _ShiftRide(60);
    await tester.pumpWidget(app(ride));
    await tester.pumpAndSettle();

    final header = find.byIcon(FluentIcons.command_prompt);
    expect(header, findsOneWidget);
    final top = tester.getTopLeft(header).dy;
    final offset = positionOf(tester).pixels;

    await tester.tap(header);
    await tester.pump();
    expect(
      tester.getTopLeft(header).dy,
      closeTo(top, 1.5),
      reason: 'the first painted frame already holds the header',
    );
    expect(positionOf(tester).pixels, greaterThan(offset));

    await tester.pumpAndSettle();
    expect(tester.getTopLeft(header).dy, closeTo(top, 1.5));
  });

  testWidgets('the wheel scrolls back after an update', (tester) async {
    final ride = chat(60);
    await tester.pumpWidget(app(ride));
    await tester.pumpAndSettle();

    final position = positionOf(tester);
    final pointer = TestPointer(1, PointerDeviceKind.mouse);
    await tester.sendEventToBinding(
      pointer.hover(tester.getCenter(find.byType(SuperListView))),
    );

    append(ride, 60);
    ride.notifyListeners();
    await tester.pumpAndSettle();
    expect(position.extentAfter, lessThanOrEqualTo(8));

    await tester.sendEventToBinding(pointer.scroll(const Offset(0, -120)));
    await tester.pumpAndSettle();

    expect(position.extentAfter, greaterThan(80));
  });

  testWidgets('scrolling up keeps working while records arrive', (
    tester,
  ) async {
    final ride = chat(60);
    await tester.pumpWidget(app(ride));
    await tester.pumpAndSettle();

    final position = positionOf(tester);
    final pointer = TestPointer(1, PointerDeviceKind.mouse);
    await tester.sendEventToBinding(
      pointer.hover(tester.getCenter(find.byType(SuperListView))),
    );

    for (var at = 0; at < 5; at++) {
      await tester.sendEventToBinding(pointer.scroll(const Offset(0, -120)));
      await tester.pump();
      append(ride, 60 + at);
      ride.notifyListeners();
      await tester.pumpAndSettle();
    }

    expect(position.extentAfter, greaterThan(400));
  });

  testWidgets('new messages do not move a reader who scrolled up', (
    tester,
  ) async {
    final ride = chat(60);
    await tester.pumpWidget(app(ride));
    await tester.pumpAndSettle();

    final position = positionOf(tester);
    await tester.drag(find.byType(SuperListView), const Offset(0, 500));
    await tester.pumpAndSettle();
    final reading = position.pixels;
    expect(position.extentAfter, greaterThan(400));

    append(ride, 60);
    ride.notifyListeners();
    await tester.pumpAndSettle();

    expect(position.pixels, reading);
  });

  testWidgets('a growing answer does not move a reader who scrolled up', (
    tester,
  ) async {
    final ride = chat(60);
    await tester.pumpWidget(app(ride));
    await tester.pumpAndSettle();

    final position = positionOf(tester);
    await tester.drag(find.byType(SuperListView), const Offset(0, 500));
    await tester.pumpAndSettle();
    final reading = position.pixels;
    expect(position.extentAfter, greaterThan(400));

    ride.draw('r59', plainRow('r59', 'Message 59\n${'more words ' * 12}'));
    ride.notifyListeners();
    await tester.pumpAndSettle();

    expect(position.pixels, reading);
  });

  testWidgets('new messages stay in view at the end', (tester) async {
    final ride = chat(60);
    await tester.pumpWidget(app(ride));
    await tester.pumpAndSettle();

    append(ride, 60);
    ride.notifyListeners();
    await tester.pumpAndSettle();

    final position = positionOf(tester);
    expect(position.extentAfter, lessThanOrEqualTo(8));
    expect(find.text('Message 60'), findsOneWidget);
  });

  testWidgets('a growing answer stays in view at the end', (tester) async {
    final ride = chat(60);
    await tester.pumpWidget(app(ride));
    await tester.pumpAndSettle();

    ride.draw('r59', plainRow('r59', 'Message 59\n${'more words ' * 12}'));
    ride.notifyListeners();
    await tester.pumpAndSettle();

    expect(positionOf(tester).extentAfter, lessThanOrEqualTo(8));
  });

  testWidgets('coming back to the end follows new messages again', (
    tester,
  ) async {
    final ride = chat(60);
    await tester.pumpWidget(app(ride));
    await tester.pumpAndSettle();

    await tester.drag(find.byType(SuperListView), const Offset(0, 500));
    await tester.pumpAndSettle();
    expect(ride.chatAtEnd, isFalse);

    final position = positionOf(tester);
    position.jumpTo(position.maxScrollExtent);
    await tester.pumpAndSettle();
    expect(ride.chatAtEnd, isTrue);

    append(ride, 60);
    ride.notifyListeners();
    await tester.pumpAndSettle();

    expect(find.text('Message 60'), findsOneWidget);
    expect(positionOf(tester).extentAfter, lessThanOrEqualTo(8));
  });

  testWidgets('a template asset handle draws no image box', (tester) async {
    final ride = chat(1);
    ride.views['r0'] = plainRow('r0', '配置：![<图题>](asset:<id>) 完成');
    await tester.pumpWidget(app(ride));
    await tester.pumpAndSettle();

    expect(find.textContaining('图题', findRichText: true), findsNothing);
    expect(find.textContaining('完成', findRichText: true), findsOneWidget);
    expect(tester.getSize(find.byType(ChatRow)).height, lessThan(200));
  });

  testWidgets('what a person wrote is shown as they typed it', (tester) async {
    final ride = chat(1);
    ride.views['r0'] = rowOf({
      'id': 'r0',
      'role': 'user',
      'parts': [
        {'kind': 'text', 'text': '**not bold** and `not code`'},
      ],
    });
    await tester.pumpWidget(app(ride));
    await tester.pumpAndSettle();

    // The markup is the message: nothing in it is rendered.
    expect(
      find.textContaining('**not bold**', findRichText: true),
      findsOneWidget,
    );
    expect(
      find.textContaining('`not code`', findRichText: true),
      findsOneWidget,
    );
  });

  testWidgets('the whole conversation appears at once, under one spinner', (
    tester,
  ) async {
    final ride = chat(60)..historyReady = false;
    await tester.pumpWidget(app(ride));
    await tester.pump();

    // One loading state: the spinner, until the conversation can be shown
    // whole.
    expect(find.byType(ProgressRing), findsOneWidget);
    expect(find.byType(SuperListView), findsNothing);

    ride.historyReady = true;
    ride.notifyListeners();
    await tester.pumpAndSettle();

    expect(find.byType(ProgressRing), findsNothing);
    expect(opacityOf(tester).opacity, 1);
    expect(positionOf(tester).extentAfter, lessThanOrEqualTo(8));
    expect(find.text('Message 59'), findsOneWidget);
  });

  testWidgets('a body that never comes does not hold the conversation back', (
    tester,
  ) async {
    final ride = _Hanging(3);
    await tester.pumpWidget(app(ride));
    await tester.pump();
    await tester.pump(const Duration(seconds: 1));
    await tester.pumpAndSettle();

    // The rows' bodies are still being read, and were never answered: the
    // list shows what it has rather than waiting behind the spinner.
    expect(find.byType(ProgressRing), findsNothing);
    expect(find.byType(SuperListView), findsOneWidget);
  });

  testWidgets('streamed text is drawn once a frame, not once a token', (
    tester,
  ) async {
    final ride = chat(1);
    state(ride, {
      'ids': ['r0', 'r1'],
      
      'writing': {
        'id': 'r1',
        'state': 'writing',
        'prompt': {
          'kind': 'provider',
          'role': 'assistant',
          'content': [
            {'type': 'text', 'text': 'He'},
          ],
        },
      },
    });
    ride.views['r1'] = plainRow('r1', 'He');
    await tester.pumpWidget(app(ride));
    // A busy answer keeps ticking, so the frames never settle.
    await tester.pump();
    await tester.pump();
    expect(find.text('He'), findsOneWidget);

    // The document holds the answer as it is written; a token moves it.
    var written = 'He';
    void token(String text) {
      written += text;
      ride.draw('r1', plainRow('r1', written));
      ride.handleEvent(
        jsonEncode({
          'type': 'step',
          'step': {
            'kind': 'moved',
            'data': {
              'writing': 'r1',
            },
          },
        }),
      );
    }

    token('llo');
    token(' there');
    // Waiting for the frame: what streamed is not drawn yet.
    expect(find.text('Hello there'), findsNothing);

    await tester.pump();
    await tester.pump();
    expect(find.text('Hello there'), findsOneWidget);
  });

  testWidgets('a growing answer waits for the reader to come back', (
    tester,
  ) async {
    final ride = chat(60);
    await tester.pumpWidget(app(ride));
    await tester.pumpAndSettle();
    await tester.drag(find.byType(SuperListView), const Offset(0, 500));
    await tester.pumpAndSettle();
    expect(ride.chatAtEnd, isFalse);

    state(ride, {
      'ids': [...ride.rowsForTest, 'r60'],
      
      'writing': {
        'id': 'r60',
        'state': 'writing',
        'prompt': {
          'kind': 'provider',
          'role': 'assistant',
          'content': [
            {'type': 'text', 'text': 'Message 60'},
          ],
        },
      },
    });
    ride.views['r60'] = plainRow('r60', 'Message 60');
    // The status is not held — the composer shows the run — and a busy ring
    // ticks, so the frames do not settle.
    await tester.pump();
    await tester.pump();

    // The copy lists the new row, and the count is the copy's: the reader
    // away from the end still reads what the conversation now holds. What
    // waited for them is the frame around the rows, not the number.
    expect(ride.rowCount, 61);

    ride.setChatAtEnd(atEnd: true);
    // The answer being written ticks, so the frames never settle.
    await tester.pump();
    await tester.pump();

    expect(ride.rowCount, 61);
  });

  testWidgets('a screen that moves one row leaves the others alone', (
    tester,
  ) async {
    final ride = chat(4);
    await tester.pumpWidget(app(ride));
    await tester.pumpAndSettle();

    String textOf(ChatRow row) => (row.row.shape()?.parts ?? const [])
        .map((part) => part.text() ?? '')
        .join();

    Map<String, String> drawn() => {
      for (final element in find.byType(ChatRow).evaluate())
        (element.widget as ChatRow).row.id(): textOf(element.widget as ChatRow),
    };
    final before = drawn();

    ride.draw('r3', plainRow('r3', 'changed'));
    await tester.pump();
    await tester.pumpAndSettle();

    final after = drawn();
    // The row that moved says what it now holds; the ones that did not are
    // what they were.
    expect(after['r3'], contains('changed'));
    expect(after['r0'], before['r0']);
    expect(after['r1'], before['r1']);
  });

  testWidgets('a rewind shows while the reader is away', (tester) async {
    final ride = chat(60);
    await tester.pumpWidget(app(ride));
    await tester.pumpAndSettle();
    await tester.drag(find.byType(SuperListView), const Offset(0, 500));
    await tester.pumpAndSettle();

    state(ride, {'ids': ride.rowsForTest.sublist(0, 50)});
    await tester.pumpAndSettle();

    expect(ride.rowCount, 50);
  });
}
