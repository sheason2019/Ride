import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:ride_gui/app_state.dart';
import 'package:ride_gui/chat/ask_user_card.dart';
import 'package:ride_gui/l10n/l10n.dart';

void main() {
  const questions = [
    {
      'question': 'Where does the road lead?',
      'header': 'Road',
      'multi_select': false,
      'free_text': true,
      'options': [
        {'label': 'North', 'description': 'To the cold passes'},
        {'label': 'South', 'description': 'To the warm sea'},
      ],
    },
  ];

  Future<void> pump(WidgetTester tester, Widget card) async {
    await tester.pumpWidget(
      FluentApp(
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: ScaffoldPage(content: ListView(children: [card])),
      ),
    );
    await tester.pumpAndSettle();
  }

  testWidgets('an answered call settles into its question and answers', (
    tester,
  ) async {
    await pump(
      tester,
      AskUserCard(
        ride: Ride(),
        questions: questions,
        outcome: 'answered',
        answers: const [
          {
            'index': 0,
            'header': 'Road',
            'question': 'Where does the road lead?',
            'answers': ['North'],
          },
        ],
      ),
    );
    expect(find.text('Where does the road lead?'), findsOneWidget);
    expect(find.text('North'), findsOneWidget);
    expect(find.text('South'), findsNothing);
    expect(find.text('To the cold passes'), findsOneWidget);
    expect(find.text('To the warm sea'), findsNothing);
    expect(find.byType(FilledButton), findsNothing);
    expect(find.byType(TextBox), findsNothing);
  });

  testWidgets('a written answer takes the place of its options', (
    tester,
  ) async {
    await pump(
      tester,
      AskUserCard(
        ride: Ride(),
        questions: questions,
        outcome: 'answered',
        answers: const [
          {
            'index': 0,
            'header': 'Road',
            'question': 'Where does the road lead?',
            'answers': ['Somewhere between'],
          },
        ],
      ),
    );
    expect(find.text('Somewhere between'), findsOneWidget);
    expect(find.text('North'), findsNothing);
    expect(find.text('South'), findsNothing);
    expect(find.text('To the cold passes'), findsNothing);
  });

  testWidgets('a skipped call keeps its question and says it was skipped', (
    tester,
  ) async {
    await pump(
      tester,
      AskUserCard(
        ride: Ride(),
        questions: questions,
        outcome: 'skipped',
      ),
    );
    expect(find.text('Where does the road lead?'), findsOneWidget);
    expect(find.text('Skipped'), findsOneWidget);
    expect(find.text('North'), findsNothing);
  });

  testWidgets('a cancelled call keeps the question it asked', (tester) async {
    await pump(
      tester,
      AskUserCard(
        ride: Ride(),
        questions: questions,
        outcome: 'cancelled',
      ),
    );
    expect(find.text('Where does the road lead?'), findsOneWidget);
    expect(find.text('Cancelled'), findsOneWidget);
    expect(find.text('North'), findsNothing);
    expect(find.byType(FilledButton), findsNothing);
  });

  testWidgets('a cancelled call marks every question it asked', (tester) async {
    await pump(
      tester,
      AskUserCard(
        ride: Ride(),
        questions: const [
          {
            'question': 'Where does the road lead?',
            'header': 'Road',
            'options': [],
          },
          {'question': 'What do you carry?', 'header': 'Pack', 'options': []},
        ],
        outcome: 'cancelled',
      ),
    );
    expect(find.text('Where does the road lead?'), findsOneWidget);
    expect(find.text('What do you carry?'), findsOneWidget);
    expect(find.text('Cancelled'), findsNWidgets(2));
  });
}
