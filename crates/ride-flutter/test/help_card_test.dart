import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:ride_gui/app_state.dart';
import 'package:ride_gui/chat/help_card.dart';
import 'package:ride_gui/l10n/l10n.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  testWidgets('a slash usage stays on one line', (tester) async {
    final ride = Ride()
      ..menu = [
        {
          'usage': '/fork <record> [name]',
          'description':
              'Copy the current agent up to a message into a new agent',
        },
      ];
    await tester.pumpWidget(
      FluentApp(
        locale: const Locale('en'),
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: ScaffoldPage(
          content: Center(
            child: SizedBox(width: 480, child: HelpCard(ride: ride)),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    final usage = find.text('/fork <record> [name]');
    expect(usage, findsOneWidget);
    expect(tester.getSize(usage).height, lessThan(24));

    final description = find.text(
      'Copy the current agent up to a message into a new agent',
    );
    expect(description, findsOneWidget);
    expect(
      tester.getTopLeft(description).dx,
      greaterThan(tester.getTopRight(usage).dx),
    );
  });
}
