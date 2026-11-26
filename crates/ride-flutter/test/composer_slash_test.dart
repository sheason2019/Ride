import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:ride_gui/app_state.dart';
import 'package:ride_gui/chat/composer.dart';
import 'package:ride_gui/l10n/l10n.dart';

/// The catalog as the engine pushes it.
const _catalog = [
  {
    'name': 'help',
    'usage': '/help',
    'description': 'List the slash commands',
  },
  {
    'name': 'reload',
    'usage': '/reload',
    'description': 'Read config.json again',
  },
];

Future<void> _pump(WidgetTester tester, Ride ride, String writing) async {
  final text = TextEditingController(text: writing);
  final focus = FocusNode();
  addTearDown(text.dispose);
  addTearDown(focus.dispose);
  await tester.pumpWidget(
    FluentApp(
      locale: const Locale('en'),
      localizationsDelegates: AppLocalizations.localizationsDelegates,
      supportedLocales: AppLocalizations.supportedLocales,
      home: ScaffoldPage(
        content: Composer(
          ride: ride,
          text: text,
          focus: focus,
          busy: false,
          attachments: const [],
          onAttach: () async {},
          onRemove: (_) {},
          onSubmit: () async {},
          onComplete: (_) {},
          onTakeBack: () async {},
          onInterrupt: () {},
        ),
      ),
    ),
  );
  await tester.pumpAndSettle();
}

void main() {
  testWidgets('an empty box opens no slash menu', (tester) async {
    await _pump(tester, (Ride()..menu = _catalog), '');

    expect(find.byType(FlyoutContent), findsNothing);
    expect(find.text('/help'), findsNothing);
  });

  testWidgets('a message opens no slash menu', (tester) async {
    await _pump(tester, (Ride()..menu = _catalog), 'what is this');

    expect(find.byType(FlyoutContent), findsNothing);
    expect(find.text('/help'), findsNothing);
  });

  testWidgets('a line naming a command opens the menu', (tester) async {
    await _pump(tester, (Ride()..menu = _catalog), '/');

    expect(find.byType(FlyoutContent), findsOneWidget);
    expect(find.text('/help'), findsOneWidget);
    expect(find.text('/reload'), findsOneWidget);
  });

  testWidgets('typing narrows the menu to the matching name', (tester) async {
    await _pump(tester, (Ride()..menu = _catalog), '/re');

    expect(find.text('/reload'), findsOneWidget);
    expect(find.text('/help'), findsNothing);
  });

  testWidgets('a command that has taken arguments closes the menu', (
    tester,
  ) async {
    await _pump(tester, (Ride()..menu = _catalog), '/help now');

    expect(find.byType(FlyoutContent), findsNothing);
  });
}
