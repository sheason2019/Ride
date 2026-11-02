import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:ride_gui/app_state.dart';
import 'package:ride_gui/chat/composer.dart';
import 'package:ride_gui/l10n/l10n.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  testWidgets('Ctrl+V offers the clipboard to the image paste', (tester) async {
    var pasted = 0;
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
            onPasteImages: () async => pasted++,
            onRemove: (_) {},
            onSubmit: () async {},
            onComplete: (_) {},
            onTakeBack: () async {},
            onInterrupt: () {},
          ),
        ),
      ),
    );
    await tester.tap(find.byType(TextBox));
    await tester.pump();

    await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
    await tester.sendKeyEvent(LogicalKeyboardKey.keyV);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
    await tester.pump();

    expect(pasted, 1);
  });
}
