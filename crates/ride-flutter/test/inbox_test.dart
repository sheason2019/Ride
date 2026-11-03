import 'dart:convert';

import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:ride_gui/app_state.dart';
import 'package:ride_gui/chat/chat_view.dart';
import 'package:ride_gui/chat/inbox.dart';
import 'package:ride_gui/l10n/l10n.dart';
import 'package:ride_gui/src/rust/api.dart' show Failure;

import 'support/view.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  /// The move that says the conversation lists `next`: the listing itself
  /// lives in the copy the client holds, which is where a screen reads it.
  void rows(FakeRide ride, List<String> next) {
    ride.rowsForTest = next;
    ride.handleEvent(
      jsonEncode({
        'type': 'step',
        'step': {
          'kind': 'moved',
          'data': {'listing': true, 'rows': const <String>[]},
        },
      }),
    );
  }

  /// The move that says the inbox now holds `lines`: what the conversation's
  /// document holds, a message just sent among them. The state itself lives
  /// in the store the client holds.
  void live(FakeRide ride, List<String> lines) {
    ride.live = {
      'started': true,
      'inbox': [
        for (final line in lines) {'kind': 'prompt', 'text': line},
      ],
    };
    ride.handleEvent(
      jsonEncode({
        'type': 'step',
        'step': {'kind': 'live'},
      }),
    );
  }

  FakeRow userRow(String id, String text) {
    return rowOf({
      'id': id,
      'role': 'user',
      'parts': [
        {'kind': 'text', 'text': text},
      ],
    });
  }

  /// The words of a message the inbox carries, nowhere else: what the chat
  /// draws is only what the daemon took in.
  Finder inboxLine(String containing) => find.descendant(
    of: find.byType(Inbox),
    matching: find.textContaining(containing),
  );

  /// A conversation with one assistant message, ready to send from.
  FakeRide chat() {
    final ride = FakeRide()
      ..agents = [
        {'id': 'a', 'name': 'Agent'},
      ]
      ..selected = 'a'
      ..ready = true
      ..commandStub = (_) async => const <String, dynamic>{};
    ride.views['r0'] = rowOf({
      'id': 'r0',
      'role': 'assistant',
      'parts': [
        {'kind': 'markdown', 'text': 'Message 0'},
      ],
    });
    rows(ride, ['r0']);
    live(ride, []);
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

  /// Sends `text` the way a reader does: Ctrl+Enter, since Enter belongs to
  /// the box and writes a new line.
  Future<void> send(WidgetTester tester, String text) async {
    await tester.enterText(find.byType(TextBox), text);
    await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
    await tester.pump();
  }

  testWidgets('the inbox shows what the document holds, a line a message', (
    tester,
  ) async {
    final ride = chat();

    await tester.pumpWidget(app(ride));
    await tester.pumpAndSettle();
    expect(find.byType(Inbox), findsNothing);

    // The message the send appended stands in the document's inbox: it is a
    // line here before anything the daemon says of it.
    live(ride, ['hello']);
    await tester.pumpAndSettle();
    expect(find.byType(Inbox), findsOneWidget);
    expect(inboxLine('hello'), findsOneWidget);
  });

  testWidgets('the take-in takes the line with it, and the row is the chat', (
    tester,
  ) async {
    final ride = chat();

    await tester.pumpWidget(app(ride));
    await tester.pumpAndSettle();
    live(ride, ['hello']);
    await tester.pumpAndSettle();
    expect(inboxLine('hello'), findsOneWidget);

    // Taken in: the message is a record now, and the inbox is done with it.
    ride.views['u0'] = userRow('u0', 'hello');
    rows(ride, ['r0', 'u0']);
    live(ride, []);
    await tester.pumpAndSettle();

    expect(find.byType(Inbox), findsNothing);
    // One row says it, not a line beside the row: the chat holds what the
    // document holds, and nothing twice.
    expect(find.text('hello'), findsOneWidget);
  });

  testWidgets('two messages waiting are two lines, and go one take-in each', (
    tester,
  ) async {
    final ride = chat();

    await tester.pumpWidget(app(ride));
    await tester.pumpAndSettle();
    live(ride, ['again', 'again']);
    await tester.pumpAndSettle();
    expect(inboxLine('again'), findsNWidgets(2));

    ride.views['u0'] = userRow('u0', 'again');
    rows(ride, ['r0', 'u0']);
    live(ride, ['again']);
    await tester.pumpAndSettle();
    expect(inboxLine('again'), findsOneWidget);
    // One row says the one taken in; the other is still only a line.
    expect(find.text('again'), findsOneWidget);

    ride.views['u1'] = userRow('u1', 'again');
    rows(ride, ['r0', 'u0', 'u1']);
    live(ride, []);
    await tester.pumpAndSettle();
    expect(find.byType(Inbox), findsNothing);
    expect(find.text('again'), findsNWidgets(2));
  });

  testWidgets('a message that never left comes back to the composer', (
    tester,
  ) async {
    // The bridge is away, so the send is refused: nothing stood in the
    // inbox, and the text is where the composer keeps it.
    final ride = chat()
      ..commandStub = (_) async =>
          throw const Failure(code: 'transport', message: '');

    await tester.pumpWidget(app(ride));
    await tester.pumpAndSettle();
    await send(tester, 'hello');
    await tester.pump();

    expect(find.byType(Inbox), findsNothing);
    expect(
      tester.widget<TextBox>(find.byType(TextBox)).controller?.text,
      'hello',
    );
    expect(find.byType(ContentDialog), findsOneWidget);
  });

  testWidgets('a command line that failed comes back to the composer', (
    tester,
  ) async {
    // The bridge is away, so the domain cannot resolve the line: this ride
    // answers the resolution itself, as the daemon would for /reload.
    final ride = _SlashRide()
      ..agents = [
        {'id': 'a', 'name': 'Agent'},
      ]
      ..selected = 'a'
      ..ready = true
      ..commandStub = (_) async =>
          throw const Failure(code: 'transport', message: '');
    ride.views['r0'] = rowOf({
      'id': 'r0',
      'role': 'assistant',
      'parts': [
        {'kind': 'markdown', 'text': 'Message 0'},
      ],
    });
    rows(ride, ['r0']);
    live(ride, []);

    await tester.pumpWidget(app(ride));
    await tester.pumpAndSettle();
    await send(tester, '/reload');
    await tester.pump();

    expect(find.byType(Inbox), findsNothing);
    expect(
      tester.widget<TextBox>(find.byType(TextBox)).controller?.text,
      '/reload',
    );
    expect(find.byType(ContentDialog), findsOneWidget);
  });
}

/// Answers every submitted line as /reload, the way the daemon would.
class _SlashRide extends FakeRide {
  @override
  ({String name, String args, String line, String? kind})? resolveSlash(
    String line, [
    int selected = 0,
  ]) {
    return (name: 'reload', args: '', line: line, kind: 'reload');
  }
}
