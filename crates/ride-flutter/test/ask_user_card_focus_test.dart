import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/gestures.dart'
    show PointerDeviceKind, PointerDownEvent, PointerUpEvent, kPrimaryButton;
import 'package:flutter_test/flutter_test.dart';
import 'package:ride_gui/app_state.dart';
import 'package:ride_gui/chat/ask_user_card.dart';
import 'package:ride_gui/l10n/l10n.dart';

void main() {
  testWidgets('other answer focuses on press and drops the picked option', (
    tester,
  ) async {
    debugDefaultTargetPlatformOverride = TargetPlatform.macOS;
    final questions = [
      {
        'question': 'Where?',
        'header': 'Where',
        'multi_select': false,
        'free_text': true,
        'options': [
          {'label': 'North', 'description': ''},
          {'label': 'South', 'description': ''},
        ],
      },
    ];
    final ride = Ride();
    await tester.pumpWidget(
      FluentApp(
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: ScaffoldPage(
          content: ListView(
            children: [
              AskUserCard(
                ride: ride,
                questions: questions,
                waiting: 'q',
                allowDismiss: false,
              ),
            ],
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    final north = find.text('North');
    await tester.tap(north);
    await tester.pump();
    expect(find.byIcon(FluentIcons.radio_btn_on), findsOneWidget);

    final box = find.byType(TextBox);
    final gesture = await tester.startGesture(
      tester.getCenter(box),
      kind: PointerDeviceKind.mouse,
    );
    await tester.pump();
    expect(
      find.byIcon(FluentIcons.radio_btn_on),
      findsNothing,
      reason: 'the press should drop the picked option',
    );
    final editable = tester.widget<EditableText>(find.byType(EditableText));
    expect(
      editable.focusNode.hasFocus,
      isTrue,
      reason: 'the field should take focus on press, not on release',
    );
    final state = tester.state<EditableTextState>(find.byType(EditableText));
    expect(
      state.cursorCurrentlyVisible,
      isTrue,
      reason: 'the caret should be visible on the first frame of focus',
    );
    await gesture.up();

    // A click into the field while it is already focused must also bring the
    // caret back at press time, not wait for the release or the blink timer.
    await tester.pump(const Duration(milliseconds: 500));
    final gesture2 = await tester.startGesture(
      tester.getCenter(box),
      kind: PointerDeviceKind.mouse,
    );
    await tester.pump();
    expect(
      state.cursorCurrentlyVisible,
      isTrue,
      reason: 'a press on the focused field should turn the caret back on',
    );
    await gesture2.up();

    // The field applies focus inside the press itself, so its ring shares the
    // frame that drops the option. No pump between the down and these checks.
    editable.focusNode.unfocus();
    FocusManager.instance.applyFocusChangesIfNeeded();
    final press = tester.getCenter(box);
    tester.binding.handlePointerEvent(
      PointerDownEvent(
        pointer: 99,
        position: press,
        kind: PointerDeviceKind.mouse,
        buttons: kPrimaryButton,
      ),
    );
    expect(
      editable.focusNode.hasFocus,
      isTrue,
      reason: 'the press itself should apply focus, not a later microtask',
    );
    expect(
      state.cursorCurrentlyVisible,
      isTrue,
      reason: 'the press itself should start the caret',
    );
    tester.binding.handlePointerEvent(
      PointerUpEvent(
        pointer: 99,
        position: press,
        kind: PointerDeviceKind.mouse,
      ),
    );

    // Picking an option while the field is focused must paint both the pick
    // and the released field in the press frame; closing the text input
    // connection may not hold that frame's vsync.
    expect(
      editable.focusNode.hasFocus,
      isTrue,
      reason: 'the synthetic press should leave the field focused',
    );
    var focusedAtPostFrame = true;
    tester.binding.addPostFrameCallback((_) {
      focusedAtPostFrame = editable.focusNode.hasFocus;
    });
    await tester.tap(north);
    await tester.pump();
    expect(find.byIcon(FluentIcons.radio_btn_on), findsOneWidget);
    expect(
      focusedAtPostFrame,
      isFalse,
      reason: 'the pick frame should already show the field released',
    );
    expect(
      editable.focusNode.hasFocus,
      isFalse,
      reason: 'the field should let go in the pick frame',
    );

    expect(find.text('Skip'), findsNothing);
    debugDefaultTargetPlatformOverride = null;
  });
}
