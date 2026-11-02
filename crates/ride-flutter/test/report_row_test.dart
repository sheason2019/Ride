import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:ride_gui/app_state.dart';
import 'package:ride_gui/chat/chat_row.dart';
import 'package:ride_gui/l10n/l10n.dart';
import 'package:ride_gui/theme.dart';

import 'support/view.dart';

void main() {
  testWidgets('a report is one line until it is opened', (tester) async {
    final ride = Ride();
    await tester.pumpWidget(
      FluentApp(
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: ScaffoldPage(
          content: ListenableBuilder(
            listenable: ride,
            builder: (context, _) => readingColumn(
              child: ChatRow(
                ride: ride,
                row: rowOf({
                  'id': 'r1',
                  'role': 'report',
                  'sender': {'label': 'media'},
                  'parts': [
                    {'kind': 'text', 'text': 'half the frames are done'},
                  ],
                }),
              ),
            ),
          ),
        ),
      ),
    );

    expect(find.text('media reported new progress'), findsOneWidget);
    expect(find.text('half the frames are done'), findsNothing);

    await tester.tap(find.text('media reported new progress'));
    await tester.pumpAndSettle();
    expect(find.text('half the frames are done'), findsOneWidget);

    await tester.tap(find.text('media reported new progress'));
    await tester.pumpAndSettle();
    expect(find.text('half the frames are done'), findsNothing);
  });
}
