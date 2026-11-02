import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:ride_gui/app_state.dart';
import 'package:ride_gui/chat/ask_user_card.dart';
import 'package:ride_gui/l10n/l10n.dart';

final _questions = [
  {
    'question': 'Where?',
    'header': 'Where',
    'multi_select': false,
    'free_text': true,
    'options': [
      {'label': 'North', 'description': ''},
      {'label': 'South', 'description': ''},
    ],
  },
];

Future<void> _pump(
  WidgetTester tester,
  Ride ride, {
  bool allowDismiss = true,
}) async {
  await tester.pumpWidget(
    FluentApp(
      localizationsDelegates: AppLocalizations.localizationsDelegates,
      supportedLocales: AppLocalizations.supportedLocales,
      home: ScaffoldPage(
        content: ListView(
          children: [
            AskUserCard(
              ride: ride,
              questions: _questions,
              waiting: 'q',
              allowDismiss: allowDismiss,
            ),
          ],
        ),
      ),
    ),
  );
  await tester.pumpAndSettle();
}

void main() {
  testWidgets('a live question interrupts its run', (tester) async {
    final ride = Ride()
      ..stubCommands()
      ..selected = 'a1'
      ..agents = [
        {'id': 'a1', 'status': 'answering'},
      ];
    await _pump(tester, ride);

    expect(find.text('Interrupt'), findsOneWidget);
    expect(find.text('Skip'), findsNothing);

    await tester.tap(find.text('Interrupt'));
    await tester.pump();
    expect(
      tester.widget<Button>(find.widgetWithText(Button, 'Interrupt')).onPressed,
      isNull,
    );
    await tester.pumpAndSettle();
  });

  testWidgets('a question a restart left waiting interrupts too', (
    tester,
  ) async {
    final ride = Ride()
      ..stubCommands()
      ..selected = 'a1'
      ..agents = [
        {'id': 'a1', 'status': 'idle'},
      ];
    await _pump(tester, ride);

    expect(find.text('Interrupt'), findsOneWidget);
    expect(find.text('Skip'), findsNothing);
  });

  testWidgets('a Story question offers neither', (tester) async {
    final ride = Ride()
      ..stubCommands()
      ..selected = 's1'
      ..narrators = [
        {'id': 's1', 'status': 'answering'},
      ];
    await _pump(tester, ride, allowDismiss: false);

    expect(find.text('Skip'), findsNothing);
    expect(find.text('Interrupt'), findsNothing);
  });
}
