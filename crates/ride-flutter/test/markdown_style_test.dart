import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:flutter_markdown_plus/flutter_markdown_plus.dart';
import 'package:ride_gui/chat/markdown.dart';

/// A markdown widget parses its text again whenever the sheet it is handed is
/// not the sheet it had. Handing it a fresh sheet every build — which is what
/// building one per call did — meant a streamed answer reparsed every part of
/// its text on every frame, however little had changed.
void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  testWidgets('a sheet is built once per theme', (tester) async {
    late MarkdownStyleSheet first;
    late MarkdownStyleSheet second;
    late MarkdownStyleSheet thinking;

    await tester.pumpWidget(
      FluentApp(
        theme: FluentThemeData.light(),
        home: Builder(
          builder: (context) {
            first = markdownStyle(context);
            second = markdownStyle(context);
            thinking = thinkingStyle(context);
            return const SizedBox.shrink();
          },
        ),
      ),
    );

    expect(
      identical(first, second),
      isTrue,
      reason: 'the same theme hands back the same sheet, so nothing reparses',
    );
    expect(
      identical(first, thinking),
      isFalse,
      reason: 'thinking is set apart from an answer',
    );
  });

  testWidgets('an answer and a thought are two sheets, not one', (
    tester,
  ) async {
    late MarkdownStyleSheet answer;
    late MarkdownStyleSheet thought;

    await tester.pumpWidget(
      FluentApp(
        theme: FluentThemeData.light(),
        home: Builder(
          builder: (context) {
            answer = markdownStyle(context);
            thought = thinkingStyle(context);
            // Asking again hands back what was built the first time.
            expect(identical(markdownStyle(context), answer), isTrue);
            expect(identical(thinkingStyle(context), thought), isTrue);
            return const SizedBox.shrink();
          },
        ),
      ),
    );

    expect(
      identical(answer, thought),
      isFalse,
      reason: 'a thought is set quieter than an answer',
    );
    // The thought really is the quieter setting, not the answer handed back.
    expect(thought.p!.fontSize, 12.5);
    expect(answer.p!.fontSize, 14);
  });
}
