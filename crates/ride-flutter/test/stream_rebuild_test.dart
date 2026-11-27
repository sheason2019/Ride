import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:ride_gui/chat/chat_view.dart';
import 'package:ride_gui/l10n/l10n.dart';

import 'support/view.dart';

FakeRow plainRow(String id, String text) => rowOf({
  'id': id,
  'role': 'assistant',
  'parts': [
    {'kind': 'markdown', 'text': text},
  ],
});

/// A conversation of [messages] rows whose last one is the answer being
/// written, so the row waits for tokens the way a live one does.
FakeRide chat(int messages) {
  final ride = FakeRide()
    ..agents = [
      {'id': 'a', 'name': 'Agent'},
    ]
    ..selected = 'a'
    ..ready = true
    ..started = true;
  for (var at = 0; at < messages; at++) {
    ride.rowsForTest = [
      ...ride.rowsForTest,
      'r$at',
    ];
    ride.views['r$at'] = plainRow('r$at', 'Message $at');
  }
  return ride;
}

/// A token as the client receives it: rows changed where the listing did
/// not, and the row being written is the one it names.
String token(String row) =>
    '{"type":"step","step":{"kind":"moved","data":{"changed":[${row.substring(1)}]}}}';

void main() {
  testWidgets('a streamed token does not rebuild the conversation', (
    tester,
  ) async {
    var chatBuilds = 0;
    final ride = chat(30);

    await tester.pumpWidget(
      FluentApp(
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: ScaffoldPage(
          content: ListenableBuilder(
            listenable: ride,
            builder: (context, _) {
              chatBuilds++;
              return ChatView(ride: ride);
            },
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    final before = chatBuilds;

    // Forty tokens of one answer, one per frame, the way a provider writes.
    for (var at = 0; at < 40; at++) {
      ride.handleEvent(token('r29'));
      await tester.pump(const Duration(milliseconds: 16));
    }
    await tester.pumpAndSettle();

    // The answer's row is what draws a token. The conversation's own frame
    // — the sidebar, the list, the composer — is not told about it at all,
    // so a streamed write costs one row rather than every row on screen.
    expect(
      chatBuilds - before,
      0,
      reason: 'a streamed token rebuilt the conversation ${chatBuilds - before} times',
    );
  });

  /// A move that names the listing moved the conversation's own frame: a row
  /// joined or left, and what is drawn around the rows is news again.
  testWidgets('a move that names the listing rebuilds the conversation', (
    tester,
  ) async {
    var chatBuilds = 0;
    final ride = chat(30);

    await tester.pumpWidget(
      FluentApp(
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: ScaffoldPage(
          content: ListenableBuilder(
            listenable: ride,
            builder: (context, _) {
              chatBuilds++;
              return ChatView(ride: ride);
            },
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    final before = chatBuilds;
    ride.handleEvent(
      '{"type":"step","step":{"kind":"moved","data":{"listing":30,"changed":[29]}}}',
    );
    await tester.pump();

    expect(
      chatBuilds - before,
      greaterThan(0),
      reason: 'the listing moved and the frame was not rebuilt',
    );
  });

  /// A token lands in one record, and the row that holds that record is the
  /// only one told: it watches the record itself, so the document says which
  /// row moved and nothing compares ids to find out.
  testWidgets('a token reaches the row whose record it landed in', (
    tester,
  ) async {
    final ride = chat(8);
    await tester.pumpWidget(
      FluentApp(
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: ScaffoldPage(content: ChatView(ride: ride)),
      ),
    );
    await tester.pumpAndSettle();

    // The answer written into r7, and drawn.
    ride.draw('r7', plainRow('r7', 'Hello'));
    ride.handleEvent(token('r7'));
    await tester.pump();
    await tester.pumpAndSettle();
    expect(find.text('Hello'), findsOneWidget);

    // Another token: the same row again, and only it.
    ride.draw('r7', plainRow('r7', 'Hello there'));
    ride.handleEvent(token('r7'));
    await tester.pump();
    await tester.pumpAndSettle();
    expect(find.text('Hello there'), findsOneWidget);
  });

  testWidgets('news other than a token still rebuilds the conversation', (
    tester,
  ) async {
    var chatBuilds = 0;
    final ride = chat(4);

    await tester.pumpWidget(
      FluentApp(
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: ScaffoldPage(
          content: ListenableBuilder(
            listenable: ride,
            builder: (context, _) {
              chatBuilds++;
              return ChatView(ride: ride);
            },
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
    final before = chatBuilds;

    // The inbox moved: that is not a streamed answer, so the frame is told.
    ride.handleEvent(
      '{"type":"step","step":{"kind":"live","data":{"inbox":['
      '{"id":"i1","text":"queued"}]}}}',
    );
    await tester.pump();

    expect(
      chatBuilds - before,
      greaterThan(0),
      reason: 'a change beside the rows was not drawn',
    );
  });
}
