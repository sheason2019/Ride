import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:ride_gui/app_state.dart';
import 'package:ride_gui/chat/composer.dart';
import 'package:ride_gui/l10n/l10n.dart';

Future<void> _pump(
  WidgetTester tester,
  Ride ride, {
  String writing = '',
}) async {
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

Ride _ride({
  required String model,
  required List<Map<String, dynamic>> models,
}) {
  return Ride()
    ..stubCommands()
    ..selected = 'a1'
    ..agents = [
      {'id': 'a1', 'model': model},
    ]
    ..modelsReady = true
    ..models = models;
}

void main() {
  testWidgets('the send button keeps the lower corner of a wrapped composer', (
    tester,
  ) async {
    await _pump(
      tester,
      _ride(model: 'm', models: []),
      writing: 'one\ntwo\nthree\nfour',
    );
    final box = tester.getRect(find.byType(TextBox));
    final send = tester.getRect(
      find.ancestor(
        of: find.byIcon(FluentIcons.send),
        matching: find.byType(FilledButton),
      ),
    );
    expect(send.bottom, closeTo(box.bottom - 5, 1));
    expect(send.center.dy, greaterThan(box.center.dy));
  });

  testWidgets('an agent keeps the model it names when the config drops it', (
    tester,
  ) async {
    final ride = _ride(model: 'glm-5.3-flash', models: []);

    await _pump(tester, ride);

    expect(find.text('glm-5.3-flash'), findsOneWidget);
    expect(find.text('Select model'), findsNothing);

    await tester.tap(find.text('glm-5.3-flash'));
    await tester.pumpAndSettle();

    expect(find.text('No models configured'), findsOneWidget);
    expect(find.text('Configure models'), findsOneWidget);
  });

  testWidgets('picking a model asks the domain for it', (tester) async {
    final sent = <Map<String, dynamic>>[];
    final ride = _ride(
      model: 'glm-5.3-flash',
      models: [
        {'name': 'glm-5.3-flash-anthropic'},
      ],
    );
    ride.commandStub = (command) async {
      sent.add(command);
      return const {};
    };

    await _pump(tester, ride);

    expect(find.text('glm-5.3-flash'), findsOneWidget);

    await tester.tap(find.text('glm-5.3-flash'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('glm-5.3-flash-anthropic').last);
    await tester.pumpAndSettle();

    expect(sent, [
      {'type': 'set_model', 'model': 'glm-5.3-flash-anthropic'},
    ]);
  });

  testWidgets('a configured model is shown as it is', (tester) async {
    final ride = _ride(
      model: 'glm-5.3-flash',
      models: [
        {'name': 'glm-5.3-flash'},
      ],
    );

    await _pump(tester, ride);

    expect(find.text('glm-5.3-flash'), findsOneWidget);
    expect(find.text('Select model'), findsNothing);
  });
}
