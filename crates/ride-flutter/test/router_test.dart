import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:ride_gui/app/router.dart';
import 'package:ride_gui/app_state.dart';
import 'package:ride_gui/chat/chat_view.dart';
import 'package:ride_gui/l10n/l10n.dart';
import 'package:ride_gui/ui/reference_images.dart';
import 'package:ride_gui/ui/sidebar_tiles.dart';

Future<GoRouter> pumpRouter(
  WidgetTester tester, {
  Ride? ride,
}) async {
  final state = (ride ?? Ride())..stubCommands();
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



  testWidgets('an ordinary agent has a Persona page', (tester) async {
    final router = await pumpRouter(tester);
    router.go('/agents/agent-1/self');
    await tester.pumpAndSettle();

    expect(find.text('Persona'), findsWidgets);
    expect(find.text('No persona written yet.'), findsOneWidget);
    expect(find.text('No long-term memories yet.'), findsOneWidget);
    expect(find.byTooltip('Export agent'), findsOneWidget);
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

}
