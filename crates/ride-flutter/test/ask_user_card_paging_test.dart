import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:ride_gui/app_state.dart';
import 'package:ride_gui/chat/ask_user_card.dart';
import 'package:ride_gui/l10n/l10n.dart';

void main() {
  testWidgets('a multi-question call shows one question at a time', (
    tester,
  ) async {
    final questions = [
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
      {
        'question': 'When?',
        'header': 'When',
        'multi_select': false,
        'free_text': true,
        'options': [
          {'label': 'Now', 'description': ''},
          {'label': 'Later', 'description': ''},
        ],
      },
    ];
    final ride = Ride();
    await tester.pumpWidget(
      FluentApp(
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: ScaffoldPage(
          content: ListView(
            children: [
              AskUserCard(
                ride: ride,
                questions: questions,
                waiting: 'q',
                allowDismiss: false,
              ),
            ],
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.text('Where?'), findsOneWidget);
    expect(find.text('When?'), findsNothing);
    expect(find.text('1 / 2'), findsOneWidget);
    expect(find.text('Back'), findsNothing);
    expect(
      tester
          .widget<FilledButton>(find.widgetWithText(FilledButton, 'Next'))
          .onPressed,
      isNull,
    );

    await tester.tap(find.text('North'));
    await tester.pump();
    await tester.tap(find.text('Next'));
    await tester.pump();

    expect(find.text('Where?'), findsNothing);
    expect(find.text('When?'), findsOneWidget);
    expect(find.text('2 / 2'), findsOneWidget);
    expect(find.text('Next'), findsNothing);
    expect(
      tester
          .widget<FilledButton>(find.widgetWithText(FilledButton, 'Answer'))
          .onPressed,
      isNull,
    );

    await tester.tap(find.text('Now'));
    await tester.pump();
    expect(
      tester
          .widget<FilledButton>(find.widgetWithText(FilledButton, 'Answer'))
          .onPressed,
      isNotNull,
    );

    await tester.tap(find.text('Back'));
    await tester.pump();
    expect(find.text('Where?'), findsOneWidget);
    expect(find.byIcon(FluentIcons.radio_btn_on), findsOneWidget);

    await tester.tap(find.text('Next'));
    await tester.pump();
    expect(find.text('When?'), findsOneWidget);
    expect(
      tester
          .widget<FilledButton>(find.widgetWithText(FilledButton, 'Answer'))
          .onPressed,
      isNotNull,
    );
    await tester.pumpAndSettle();
  });
}
