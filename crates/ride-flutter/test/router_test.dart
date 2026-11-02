import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:ride_gui/app/router.dart';
import 'package:ride_gui/app_state.dart';
import 'package:ride_gui/chat/chat_view.dart';
import 'package:ride_gui/forms/story_profile_page.dart';
import 'package:ride_gui/l10n/l10n.dart';
import 'package:ride_gui/ui/reference_images.dart';
import 'package:ride_gui/ui/sidebar_tiles.dart';

Ride narratorRide({bool withStory = false}) => Ride()
  ..stubCommands()
  ..stories = [
    if (withStory)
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
      'role': 'narrator',
      'story_id': 'story-1',
      'model': 'test-model',
      'created_at': '2026-10-25T10:00:00Z',
      'seen_at': '2026-10-25T10:00:00Z',
      'characters': const <Map<String, dynamic>>[],
    },
  ]
  ..selected = 'save-1';

Future<GoRouter> pumpRouter(
  WidgetTester tester, {
  String mode = 'agents',
  Ride? ride,
}) async {
  final state = (ride ?? Ride())..stubCommands();
  state.sidebarMode = mode;
  final router = rideRouter(state);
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

void main() {
  testWidgets('a page above the chat goes back to it', (tester) async {
    final router = await pumpRouter(tester);
    expect(find.byKey(const ValueKey('new:agent')), findsOneWidget);

    router.go('/settings');
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('settings')), findsOneWidget);
    expect(find.byKey(const ValueKey('new:agent')), findsNothing);

    await tester.tap(find.byIcon(FluentIcons.back));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('new:agent')), findsOneWidget);
    expect(find.byKey(const ValueKey('settings')), findsNothing);
  });

  testWidgets('the Settings button is active only on its page', (tester) async {
    final router = await pumpRouter(tester);
    Color? background() => tester
        .widget<IconButton>(find.byKey(const ValueKey('settings:button')))
        .style
        ?.backgroundColor
        ?.resolve(const <WidgetState>{});
    final inactive = background();
    Color? modeBackground() => tester
        .widget<Button>(find.widgetWithText(Button, 'Agents'))
        .style
        ?.backgroundColor
        ?.resolve(const <WidgetState>{});
    final activeMode = modeBackground();

    expect(inactive, isNotNull);
    expect(activeMode, isNotNull);

    router.go('/settings');
    await tester.pumpAndSettle();
    expect(background(), isNot(equals(inactive)));
    expect(
      modeBackground(),
      activeMode,
      reason: 'the list still says which kind it holds',
    );

    await tester.tap(find.byIcon(FluentIcons.back));
    await tester.pumpAndSettle();
    expect(background(), inactive);
    expect(modeBackground(), activeMode);
  });

  testWidgets('a selected agent is not active while Settings is open', (
    tester,
  ) async {
    final ride = Ride()
      ..stubCommands()
      ..agents = [
        {
          'id': 'agent-1',
          'name': 'Ada',
          'role': 'agent',
          'top_level': true,
          'seen_at': '2026-10-25T11:00:00Z',
          'parent_id': null,
          'status': 'idle',
        },
      ]
      ..selected = 'agent-1';
    final router = await pumpRouter(tester, ride: ride);
    bool selected() => tester
        .widget<ListTile>(
          find.descendant(
            of: find.byType(AgentTile),
            matching: find.byType(ListTile),
          ),
        )
        .selected;

    expect(selected(), isTrue);

    router.go('/settings');
    await tester.pumpAndSettle();
    expect(selected(), isFalse);

    await tester.tap(find.byIcon(FluentIcons.back));
    await tester.pumpAndSettle();
    expect(selected(), isTrue);
  });

  testWidgets('something new starts from beside the tabs', (tester) async {
    await pumpRouter(tester);
    await tester.tap(find.byKey(const ValueKey('new:item')));
    await tester.pumpAndSettle();
    final menu = find.byType(MenuFlyout);
    expect(menu, findsOneWidget);
    expect(
      find.descendant(of: menu, matching: find.text('New agent')),
      findsOneWidget,
    );
    expect(
      find.descendant(of: menu, matching: find.text('Import…')),
      findsOneWidget,
    );
  });

  testWidgets('the Stories tab offers the same menu', (tester) async {
    await pumpRouter(tester, mode: 'stories');
    await tester.tap(find.byKey(const ValueKey('new:item')));
    await tester.pumpAndSettle();
    final menu = find.byType(MenuFlyout);
    expect(menu, findsOneWidget);
    expect(
      find.descendant(of: menu, matching: find.text('New agent')),
      findsOneWidget,
    );
    expect(
      find.descendant(of: menu, matching: find.text('Import…')),
      findsOneWidget,
    );
  });

  testWidgets('a new agent opens a conversation with nothing said', (
    tester,
  ) async {
    final ride = Ride()
      ..stubCommands()
      ..agents = [
        {
          'id': 'agent-1',
          'name': 'Ada',
          'role': 'agent',
          'top_level': true,
          'seen_at': '2026-10-25T11:00:00Z',
          'parent_id': null,
          'status': 'idle',
        },
      ]
      ..selected = 'agent-1';
    await pumpRouter(tester, ride: ride);
    expect(find.byKey(const ValueKey('new:agent')), findsNothing);

    await tester.tap(find.byKey(const ValueKey('new:item')));
    await tester.pumpAndSettle();
    await tester.tap(
      find.descendant(
        of: find.byType(MenuFlyout),
        matching: find.text('New agent'),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.byType(MenuFlyout), findsNothing);
    expect(find.byKey(const ValueKey('new:agent')), findsOneWidget);
  });

  testWidgets('the Narrator header opens its save details', (tester) async {
    final ride = narratorRide();
    await pumpRouter(tester, ride: ride);

    final details = find.descendant(
      of: find.byType(ChatView),
      matching: find.byIcon(FluentIcons.save),
    );
    expect(details, findsOneWidget);

    await tester.tap(details);
    await tester.pumpAndSettle();

    expect(
      find.text("This save's cast and logs. The script stays with the Story."),
      findsOneWidget,
    );
    expect(find.text('Continue playing'), findsOneWidget);
    expect(ride.selected, 'save-1');
  });

  testWidgets('the Narrator header goes back to its Story', (tester) async {
    final ride = narratorRide(withStory: true);
    await pumpRouter(tester, ride: ride);

    final back = find.descendant(
      of: find.byType(ChatView),
      matching: find.byIcon(FluentIcons.back),
    );
    expect(back, findsOneWidget);

    await tester.tap(back);
    await tester.pumpAndSettle();

    expect(find.byType(StoryProfilePage), findsOneWidget);
    expect(ride.selected, 'save-1');
  });

  testWidgets('an ordinary agent has a Persona page', (tester) async {
    final router = await pumpRouter(tester);
    router.go('/agents/agent-1/self');
    await tester.pumpAndSettle();

    expect(find.text('Persona'), findsWidgets);
    expect(find.text('No persona written yet.'), findsOneWidget);
    expect(find.text('No long-term memories yet.'), findsOneWidget);
    expect(find.byTooltip('Export agent'), findsOneWidget);
  });

  testWidgets('a Story profile exports from its header', (tester) async {
    final router = await pumpRouter(
      tester,
      ride: narratorRide(withStory: true),
    );
    router.go('/stories/story-1/profile');
    await tester.pumpAndSettle();
    expect(find.text('Ashfall'), findsWidgets);
    expect(find.byTooltip('Export story'), findsOneWidget);
  });

  testWidgets('agent tiles line up with each other', (tester) async {
    final ride = Ride()
      ..stubCommands()
      ..agents = [
        {
          'id': 'agent-1',
          'name': 'Ada',
          'role': 'agent',
          'top_level': true,
          'seen_at': '2026-10-25T11:00:00Z',
          'parent_id': null,
          'status': 'idle',
        },
        {
          'id': 'agent-2',
          'name': 'Bob',
          'role': 'agent',
          'top_level': true,
          'seen_at': '2026-10-25T11:00:00Z',
          'parent_id': null,
          'status': 'idle',
        },
      ]
      ..selected = 'agent-1';
    await pumpRouter(tester, ride: ride);

    Finder title(String name) =>
        find.descendant(of: find.byType(AgentTile), matching: find.text(name));
    expect(
      tester.getTopLeft(title('Ada')).dx,
      closeTo(tester.getTopLeft(title('Bob')).dx, 0.5),
    );
  });

  testWidgets('an agent chat opens its Persona page', (tester) async {
    final ride = Ride()
      ..stubCommands()
      ..agents = [
        {
          'id': 'agent-1',
          'name': 'Ada',
          'role': 'agent',
          'top_level': true,
          'seen_at': '2026-10-25T11:00:00Z',
          'parent_id': null,
          'status': 'idle',
        },
      ]
      ..selected = 'agent-1';
    await pumpRouter(tester, ride: ride);

    final avatar = find.descendant(
      of: find.byType(ChatView),
      matching: find.byType(MediaThumb),
    );
    expect(avatar, findsOneWidget);
    expect(
      find.ancestor(of: avatar, matching: find.byType(IconButton)),
      findsNothing,
    );
    final persona = find.ancestor(
      of: avatar,
      matching: find.byType(GestureDetector),
    );
    expect(persona, findsOneWidget);
    expect(
      find.descendant(of: avatar, matching: find.byType(Tooltip)),
      findsNothing,
    );

    final tooltipHost = find.ancestor(
      of: avatar,
      matching: find.byType(Tooltip),
    );
    expect(tooltipHost, findsOneWidget);
    final tooltip = tester.state<TooltipState>(tooltipHost);
    expect(tooltip.ensureTooltipVisible(), isTrue);
    await tester.pumpAndSettle();

    final personaTooltip = find.text('Persona', findRichText: true);
    expect(personaTooltip, findsOneWidget);
    final avatarRect = tester.getRect(avatar);
    final tooltipRect = tester.getRect(personaTooltip);
    expect((tooltipRect.center.dx - avatarRect.center.dx).abs(), lessThan(80));
    expect((tooltipRect.center.dy - avatarRect.center.dy).abs(), lessThan(120));

    await tester.tap(persona);
    await tester.pumpAndSettle();

    expect(find.text('Persona'), findsWidgets);
    expect(find.text('No persona written yet.'), findsOneWidget);
    expect(find.text('No long-term memories yet.'), findsOneWidget);
  });

  testWidgets('a profile holds a save above it and a card under the save', (
    tester,
  ) async {
    final router = await pumpRouter(tester);

    router.go('/stories/story-1/profile');
    await tester.pumpAndSettle();
    expect(find.text('Story profile'), findsWidgets);
    expect(
      find.descendant(
        of: find.byType(StoryProfilePage),
        matching: find.byIcon(FluentIcons.back),
      ),
      findsNothing,
    );

    router.go(
      '/stories/story-1/profile/narrators/narrator-1/characters/char-1',
    );
    await tester.pumpAndSettle();
    expect(find.text('Character details'), findsOneWidget);

    await tester.tap(find.byIcon(FluentIcons.back));
    await tester.pumpAndSettle();
    expect(find.text('The Narrator save does not exist.'), findsOneWidget);

    await tester.tap(find.byIcon(FluentIcons.back));
    await tester.pumpAndSettle();
    expect(find.text('Story profile'), findsWidgets);
    expect(
      find.descendant(
        of: find.byType(StoryProfilePage),
        matching: find.byIcon(FluentIcons.back),
      ),
      findsNothing,
    );
  });
}
