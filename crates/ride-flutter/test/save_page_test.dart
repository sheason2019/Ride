import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:ride_gui/app/router.dart';
import 'package:ride_gui/app_state.dart';
import 'package:ride_gui/l10n/l10n.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  Ride rideWithSave() => Ride()
    ..stories = [
      {'id': 'story-1', 'name': 'Ashfall', 'attachments': const <String>[]},
    ]
    ..narrators = [
      {
        'id': 'save-1',
        'name': 'Ashfall',
        'story_id': 'story-1',
        'model': 'test-model',
        'created_at': '2026-10-25T10:00:00Z',
        'seen_at': '2026-10-25T10:00:00Z',
        'characters': const [
          {'id': 'char-1', 'name': 'Alice', 'persona': 'Curious'},
        ],
      },
    ];

  Future<GoRouter> pump(WidgetTester tester, Ride ride) async {
    final router = rideRouter(ride);
    addTearDown(router.dispose);
    await tester.pumpWidget(
      FluentApp.router(
        locale: const Locale('en'),
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        routerConfig: router,
        builder: (context, child) => ScaffoldPage(
          padding: EdgeInsets.zero,
          content: child ?? const SizedBox(),
        ),
      ),
    );
    await tester.pumpAndSettle();
    return router;
  }

  testWidgets('the archive keeps cast and logs off its tabs', (tester) async {
    final router = await pump(tester, rideWithSave());

    router.go('/stories/story-1/profile');
    await tester.pumpAndSettle();

    expect(find.text('Script'), findsOneWidget);
    expect(find.text('Cast'), findsNothing);
    expect(find.text('Logs'), findsNothing);
  });

  testWidgets('a save page holds its cast, logs and way back to play', (
    tester,
  ) async {
    final ride = rideWithSave();
    final router = await pump(tester, ride);

    router.go('/stories/story-1/profile/narrators/save-1');
    await tester.pumpAndSettle();

    expect(
      find.text("This save's cast and logs. The script stays with the Story."),
      findsOneWidget,
    );
    expect(find.text('Alice'), findsOneWidget);
    expect(find.text('Curious'), findsOneWidget);

    await tester.tap(find.text('Logs'));
    await tester.pumpAndSettle();
    expect(find.text('Alice'), findsNothing);
    expect(find.text('No entries yet.'), findsOneWidget);

    await tester.tap(find.text('Cast'));
    await tester.pumpAndSettle();
    expect(find.text('Alice'), findsOneWidget);

    await tester.tap(find.text('Continue playing'));
    await tester.pump();
    expect(ride.selected, 'save-1');
    await tester.pump(const Duration(milliseconds: 200));
  });
}
