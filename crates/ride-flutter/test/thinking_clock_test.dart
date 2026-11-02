import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:ride_gui/app_state.dart';
import 'package:ride_gui/chat/chat_row.dart';
import 'package:ride_gui/l10n/l10n.dart';

import 'support/view.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  testWidgets('a thinking header shows the time its moments name', (
    tester,
  ) async {
    await tester.pumpWidget(
      FluentApp(
        locale: const Locale('en'),
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: ScaffoldPage(
          content: ChatRow(
            ride: Ride(),
            row: rowOf({
              'kind': 'assistant',
              'parts': [
                {
                  'kind': 'thinking',
                  'block': 0,
                  'open': false,
                  'thinking_started_at': '2026-10-25T02:00:00.123456700Z',
                  'thinking_ended_at': '2026-10-25T02:00:04.123456700Z',
                },
              ],
            }),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text('4.0s'), findsOneWidget);
  });
}
