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

/// A token as the client receives it: the conversation moved, and the row
/// being written is the one it names.
String token(String row) =>
    '{"type":"step","step":{"kind":"moved","data":{"listing":false,"rows":["$row"]}}}';

/// The stream saying which row the answer is being written into.
String writing(String row) =>
    '{"type":"step","step":{"kind":"moved","data":{"listing":false,"rows":["$row"]}}}';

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

  testWidgets('no row listens for tokens when nothing is being written', (
    tester,
  ) async {
    final ride = chat(30);
    await tester.pumpWidget(
      FluentApp(
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: ScaffoldPage(content: ChatView(ride: ride)),
      ),
    );
    await tester.pumpAndSettle();

    // A row follows the tokens only while it is the answer being written.
    // With nothing live, no row listens at all, so a token that arrives while
    // the conversation is quiet wakes nothing on screen.
    expect(
      ride.streamed.hasListeners,
      isFalse,
      reason: 'a row listens for tokens though no answer is being written',
    );
  });

  testWidgets('the row being written is the one that follows its tokens', (
    tester,
  ) async {
    final ride = chat(8);
    // The stream says the last row is the answer being written.
    ride.handleEvent(writing('r7'));
    await tester.pumpWidget(
      FluentApp(
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: ScaffoldPage(content: ChatView(ride: ride)),
      ),
    );
    await tester.pumpAndSettle();

    expect(
      ride.streamed.hasListeners,
      isTrue,
      reason: 'the answer being written does not follow its tokens',
    );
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
