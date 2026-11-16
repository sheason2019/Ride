import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:ride_gui/app_state.dart';
import 'package:ride_gui/chat/composer.dart';
import 'package:ride_gui/l10n/l10n.dart';

/// The composer as a screen of a busy agent draws it: what the button does
/// while the agent answers is what the box holds, not the state alone.
Future<void> _pump(
  WidgetTester tester, {
  required String writing,
  required void Function() onSubmit,
  required void Function() onInterrupt,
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
          ride: Ride(),
          text: text,
          focus: focus,
          busy: true,
          attachments: const [],
          onAttach: () async {},
          onRemove: (_) {},
          onSubmit: () async => onSubmit(),
          onComplete: (_) {},
          onTakeBack: () async {},
          onInterrupt: onInterrupt,
        ),
      ),
    ),
  );
  await tester.pumpAndSettle();
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  testWidgets('a draft in a busy composer is sent, not stopped', (
    tester,
  ) async {
    var sent = 0;
    var interrupted = 0;
    await _pump(
      tester,
      writing: 'a second thought',
      onSubmit: () => sent++,
      onInterrupt: () => interrupted++,
    );

    // The button offers the send: the draft is a message for the inbox,
    // which the agent takes up when it is done with what it answers now.
    expect(find.byIcon(FluentIcons.send), findsOneWidget);
    expect(find.byIcon(FluentIcons.stop_solid), findsNothing);

    await tester.tap(find.byIcon(FluentIcons.send));
    await tester.pumpAndSettle();

    expect(sent, 1, reason: 'the draft did not go to the inbox');
    expect(interrupted, 0, reason: 'sending a draft cut the agent off');
  });

  testWidgets('an empty busy composer stops', (tester) async {
    var sent = 0;
    var interrupted = 0;
    await _pump(
      tester,
      writing: '',
      onSubmit: () => sent++,
      onInterrupt: () => interrupted++,
    );

    expect(find.byIcon(FluentIcons.stop_solid), findsOneWidget);
    expect(find.byIcon(FluentIcons.send), findsNothing);

    await tester.tap(find.byIcon(FluentIcons.stop_solid));
    await tester.pumpAndSettle();

    expect(interrupted, 1, reason: 'an empty composer did not stop the agent');
    expect(sent, 0, reason: 'an empty composer sent something');
  });

  testWidgets('spacing alone stops, as an empty composer does', (tester) async {
    var sent = 0;
    var interrupted = 0;
    await _pump(
      tester,
      writing: '  \n ',
      onSubmit: () => sent++,
      onInterrupt: () => interrupted++,
    );

    expect(find.byIcon(FluentIcons.stop_solid), findsOneWidget);

    await tester.tap(find.byIcon(FluentIcons.stop_solid));
    await tester.pumpAndSettle();

    expect(interrupted, 1, reason: 'spacing was read as a draft');
    expect(sent, 0);
  });

  testWidgets('Ctrl+Enter sends a draft while the agent answers', (
    tester,
  ) async {
    var sent = 0;
    var interrupted = 0;
    await _pump(
      tester,
      writing: 'one more',
      onSubmit: () => sent++,
      onInterrupt: () => interrupted++,
    );
    await tester.tap(find.byType(TextBox));
    await tester.pump();

    await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
    await tester.pumpAndSettle();

    expect(sent, 1, reason: 'the shortcut did not send a draft');
    expect(interrupted, 0);
  });
}
