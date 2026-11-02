import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:ride_gui/app_state.dart';
import 'package:ride_gui/forms/story_profile_page.dart';
import 'package:ride_gui/l10n/l10n.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  testWidgets('a Story opens its saves and can start or delete one', (
    tester,
  ) async {
    final ride = Ride()
      ..stories = [
        {
          'id': 'story-1',
          'name': 'Ashfall',
          'description': 'A mystery in the ash.',
          'attachments': const <String>[],
        },
      ]
      ..narrators = [
        {
          'id': 'save-1',
          'name': 'Ashfall',
          'story_id': 'story-1',
          'model': 'test-model',
          'created_at': '2026-10-25T10:00:00Z',
          'seen_at': '2026-10-25T11:00:00Z',
          'characters': const <Map<String, dynamic>>[],
        },
      ]
      ..models = [
        {'name': 'test-model'},
      ];

    await tester.pumpWidget(
      FluentApp(
        locale: const Locale('en'),
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: ScaffoldPage(
          content: StoryProfilePage(ride: ride, storyId: 'story-1'),
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.text('Ashfall'), findsWidgets);
    expect(find.text('Media'), findsNothing);
    expect(find.text('Start playing'), findsNothing);
    expect(find.textContaining('Save ·'), findsOneWidget);

    await tester.tap(find.text('New save'));
    await tester.pumpAndSettle();
    expect(
      find.text('Choose the model this Narrator runs on.'),
      findsOneWidget,
    );

    final selector = tester.getRect(find.byType(ComboBox<String>));
    final confirm = tester.getRect(
      find.descendant(
        of: find.byType(ContentDialog),
        matching: find.widgetWithText(FilledButton, 'New save'),
      ),
    );
    expect(selector.right, closeTo(confirm.right, 0.5));

    await tester.tap(find.text('cancel'));
    await tester.pumpAndSettle();
    expect(find.text('Choose the model this Narrator runs on.'), findsNothing);

    await tester.tap(find.text('Script'));
    await tester.pumpAndSettle();
    expect(find.text('A mystery in the ash.'), findsOneWidget);

    await tester.tap(find.text('Saves'));
    await tester.pumpAndSettle();
    expect(find.textContaining('Save ·'), findsOneWidget);

    await tester.longPress(find.textContaining('Save ·'));
    await tester.pumpAndSettle();
    expect(find.text('Delete save'), findsOneWidget);

    await tester.tap(find.text('Delete save'));
    await tester.pumpAndSettle();
    expect(find.text('Delete this save?'), findsOneWidget);
    expect(
      find.text(
        'Its cast, logs, and conversation are removed, and this cannot be '
        'undone. The Story and its script stay.',
      ),
      findsOneWidget,
    );

    await tester.tap(find.text('cancel'));
    await tester.pumpAndSettle();
    expect(find.text('Delete this save?'), findsNothing);

    await tester.tapAt(
      tester.getCenter(find.textContaining('Save ·')),
      buttons: kSecondaryButton,
    );
    await tester.pumpAndSettle();
    expect(find.text('Delete save'), findsOneWidget);

    await tester.tap(find.text('Delete save'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('cancel'));
    await tester.pumpAndSettle();
    expect(find.text('Delete this save?'), findsNothing);
  });

  testWidgets('opening a save starts playing that Narrator', (tester) async {
    final ride = Ride()
      ..stories = [
        {
          'id': 'story-1',
          'name': 'Ashfall',
          'description': 'A mystery in the ash.',
          'attachments': const <String>[],
        },
      ]
      ..narrators = [
        {
          'id': 'save-1',
          'name': 'Ashfall',
          'story_id': 'story-1',
          'model': 'test-model',
          'created_at': '2026-10-25T10:00:00Z',
          'seen_at': '2026-10-25T11:00:00Z',
          'characters': const <Map<String, dynamic>>[],
        },
      ];
    final router = GoRouter(
      initialLocation: '/stories/story-1/profile',
      routes: [
        GoRoute(
          path: '/',
          builder: (context, state) => const Center(child: Text('Narrator')),
        ),
        GoRoute(
          path: '/stories/:storyId/profile',
          builder: (context, state) => StoryProfilePage(
            ride: ride,
            storyId: state.pathParameters['storyId']!,
          ),
        ),
      ],
    );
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
    expect(find.textContaining('Save ·'), findsOneWidget);

    await tester.tap(find.textContaining('Save ·'));
    await tester.pumpAndSettle();

    expect(ride.selected, 'save-1');
    expect(find.text('Narrator'), findsOneWidget);
    expect(find.byType(StoryProfilePage), findsNothing);
  });
}
