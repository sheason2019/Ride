import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:ride_gui/app_state.dart';
import 'package:ride_gui/chat/new_chat_page.dart';
import 'package:ride_gui/l10n/l10n.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  Future<void> pump(WidgetTester tester, {Ride? ride}) async {
    final router = GoRouter(
      routes: [
        GoRoute(
          path: '/',
          builder: (context, state) =>
              ScaffoldPage(content: NewChatPage(ride: ride ?? Ride())),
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
      ),
    );
    await tester.pumpAndSettle();
  }

  testWidgets('a new agent keeps its own page', (tester) async {
    await pump(tester);
    expect(find.text('New agent'), findsOneWidget);
    expect(
      find.text('The first message makes the agent; its name is made for you.'),
      findsOneWidget,
    );
    expect(find.text('Type a message to start a new agent…'), findsOneWidget);
    expect(find.text('Slash commands'), findsOneWidget);
  });

  testWidgets('the effort pill offers only the model\'s levels', (
    tester,
  ) async {
    final ride = Ride()
      ..models = [
        {
          'name': 'glm',
          'provider': 'p',
          'effort': ['low', 'high', 'max'],
          'default': true,
        },
      ];
    await pump(tester, ride: ride);

    expect(find.text('Default'), findsOneWidget);
    await tester.tap(find.text('Default'));
    await tester.pumpAndSettle();

    expect(find.text('Light thinking'), findsOneWidget);
    expect(find.text('Low'), findsOneWidget);
    expect(find.text('High'), findsOneWidget);
    expect(find.text('Max'), findsOneWidget);
    expect(find.text('Medium'), findsNothing);
    expect(find.byIcon(FluentIcons.check_mark), findsNothing);

    await tester.tap(find.text('Low'));
    await tester.pumpAndSettle();
    expect(find.text('Low'), findsOneWidget);
    expect(find.text('Light thinking'), findsNothing);
  });

  testWidgets('the current model carries the only selection mark', (
    tester,
  ) async {
    final ride = Ride()
      ..models = [
        {'name': 'alpha', 'provider': 'p', 'default': true},
        {'name': 'beta', 'provider': 'p'},
      ];
    await pump(tester, ride: ride);
    await tester.tap(find.text('alpha').first);
    await tester.pumpAndSettle();

    final tiles = tester
        .widgetList<FlyoutListTile>(find.byType(FlyoutListTile))
        .toList();
    expect(tiles, hasLength(2));
    expect(tiles[0].selected, isTrue);
    expect(tiles[1].selected, isFalse);
    expect(find.byIcon(FluentIcons.check_mark), findsNothing);
    // The mobile dialog keeps the filter; only the flyout-driven focus is
    // held back.
    expect(find.text('filter models'), findsOneWidget);
  });

  testWidgets('the model dialog survives the soft keyboard', (tester) async {
    final ride = Ride()
      ..models = [
        {'name': 'alpha', 'provider': 'p', 'default': true},
        {'name': 'beta', 'provider': 'p'},
      ];
    await pump(tester, ride: ride);
    await tester.tap(find.text('alpha').first);
    await tester.pumpAndSettle();
    expect(find.byType(ContentDialog), findsOneWidget);

    tester.view.viewInsets = const FakeViewPadding(bottom: 300);
    addTearDown(tester.view.resetViewInsets);
    await tester.pumpAndSettle();

    expect(find.byType(ContentDialog), findsOneWidget);
    expect(find.text('beta'), findsOneWidget);
  });

  testWidgets('a model without efforts has no effort pill', (tester) async {
    final ride = Ride()
      ..models = [
        {'name': 'plain', 'provider': 'p', 'default': true},
      ];
    await pump(tester, ride: ride);
    expect(find.text('Default'), findsNothing);
    expect(find.text('plain'), findsOneWidget);
  });
}
