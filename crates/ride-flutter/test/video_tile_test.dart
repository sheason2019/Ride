import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:ride_gui/app_state.dart';
import 'package:ride_gui/chat/chat_row.dart';
import 'package:ride_gui/l10n/l10n.dart';

import 'support/view.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  Widget app(Widget child) {
    return FluentApp(
      localizationsDelegates: AppLocalizations.localizationsDelegates,
      supportedLocales: AppLocalizations.supportedLocales,
      home: ScaffoldPage(content: ListView(children: [child])),
    );
  }

  testWidgets('a video part is a play box, not an image', (tester) async {
    await tester.pumpWidget(
      app(
        ChatRow(
          key: const ValueKey('a'),
          ride: Ride(),
          row: rowOf({
            'id': 'r0',
            'role': 'assistant',
            'parts': [
              {'kind': 'video', 'url': 'asset:clips/clip.mp4'},
            ],
          }),
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.byIcon(FluentIcons.play_solid), findsOneWidget);
    expect(tester.takeException(), isNull);
  });
}
