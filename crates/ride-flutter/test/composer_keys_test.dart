import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:ride_gui/app_state.dart';
import 'package:ride_gui/chat/composer.dart';
import 'package:ride_gui/l10n/l10n.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  testWidgets('Enter writes a new line and does not send', (tester) async {
    var sent = 0;
    final text = TextEditingController();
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
            busy: false,
            attachments: const [],
            onAttach: () async {},
            onRemove: (_) {},
            onSubmit: () async => sent++,
            onComplete: (_) {},
            onTakeBack: () async {},
            onInterrupt: () {},
          ),
        ),
      ),
    );
    await tester.tap(find.byType(TextBox));
    await tester.pump();
    await tester.enterText(find.byType(TextBox), 'a draft');

    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();

    // Enter belongs to the box: a draft keeps its line instead of being sent
    // by a keystroke meant to break the line.
    expect(sent, 0, reason: 'Enter sent the message');
  });

  testWidgets('Ctrl+Enter sends the message', (tester) async {
    var sent = 0;
    final text = TextEditingController();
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
            busy: false,
            attachments: const [],
            onAttach: () async {},
            onRemove: (_) {},
            onSubmit: () async => sent++,
            onComplete: (_) {},
            onTakeBack: () async {},
            onInterrupt: () {},
          ),
        ),
      ),
    );
    await tester.tap(find.byType(TextBox));
    await tester.pump();
    await tester.enterText(find.byType(TextBox), 'send me');

    await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
    await tester.pump();

    expect(sent, 1, reason: 'Ctrl+Enter did not send');
  });
}
