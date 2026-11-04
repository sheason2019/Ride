import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:gpt_markdown/gpt_markdown.dart';
import 'package:ride_gui/chat/markdown.dart';

/// A sheet is built once per theme, and handed back by identity: a fresh sheet
/// on every build is a new object however alike it looks, and everything that
/// keys its work off the sheet would begin again each time.
void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  testWidgets('a sheet is built once per theme', (tester) async {
    late GptMarkdownStyleSheet first;
    late GptMarkdownStyleSheet second;
    late GptMarkdownStyleSheet thinking;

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
      reason: 'the same theme hands back the same sheet',
    );
    expect(
      identical(first, thinking),
      isFalse,
      reason: 'thinking is set apart from an answer',
    );
  });

  testWidgets('the two themes are two sheets', (tester) async {
    late GptMarkdownStyleSheet light;
    late GptMarkdownStyleSheet dark;

    await tester.pumpWidget(
      FluentApp(
        key: const ValueKey('light'),
        theme: FluentThemeData.light(),
        home: Builder(
          builder: (context) {
            light = markdownStyle(context);
            return const SizedBox.shrink();
          },
        ),
      ),
    );
    // A key of its own: the app's state would otherwise be reused, theme and
    // all, and a second pump would read the first theme's sheet again.
    await tester.pumpWidget(
      FluentApp(
        key: const ValueKey('dark'),
        theme: FluentThemeData.dark(),
        home: Builder(
          builder: (context) {
            dark = markdownStyle(context);
            return const SizedBox.shrink();
          },
        ),
      ),
    );

    expect(
      identical(light, dark),
      isFalse,
      reason: 'a dark theme draws code and tables its own way',
    );
  });
}
