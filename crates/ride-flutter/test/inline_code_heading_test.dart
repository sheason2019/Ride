import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter_markdown_plus/flutter_markdown_plus.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:ride_gui/app_state.dart';
import 'package:ride_gui/chat/markdown.dart';

/// A view whose answer is the markdown a test writes: the same body a row
/// draws its markdown part with.
Widget app(String data) => FluentApp(
      home: ScaffoldPage(
        content: Builder(
          builder: (context) => MarkdownBody(
            data: data,
            selectable: true,
            styleSheet: markdownStyle(context),
            builders: markdownBuilders(Ride()),
          ),
        ),
      ),
    );

/// The chip the builder drew around [token]: the container and its text.
/// The chip is the one container whose only child is that token.
(Container, Text) chipOf(WidgetTester tester, String token) {
  (Container, Text)? found;
  void walk(Element element) {
    final widget = element.widget;
    if (widget is Container && (widget.child as Text?)?.data == token) {
      found = (widget, widget.child! as Text);
    }
    element.visitChildren(walk);
  }

  walk(tester.element(find.byType(MarkdownBody)));
  assert(found != null, 'no chip around "$token"');
  return found!;
}

void main() {
  testWidgets('a token in a heading reads as part of the heading', (
    tester,
  ) async {
    await tester.pumpWidget(app('# Run `npm` now\n'));
    await tester.pumpAndSettle();

    final (container, text) = chipOf(tester, 'npm');

    // The token keeps the heading's face: its size, its weight, its line
    // height — none of the body text's own reading style bleeds in.
    expect(text.style?.fontSize, 24);
    expect(text.style?.fontWeight, FontWeight.w600);
    expect(text.style?.height, 1.3);
    expect(text.style?.fontFamily, 'Menlo');

    // The chip swells with the heading: more padding around a larger face.
    final padding = container.padding! as EdgeInsets;
    expect(padding.left, closeTo(24 * 0.3, 0.01));
    expect(padding.top, closeTo(24 * 0.1, 0.01));
    final box = container.decoration! as BoxDecoration;
    expect(box.color, isNotNull);
    expect(box.border, isNotNull);
    expect(
      (box.borderRadius! as BorderRadius).topLeft.x,
      greaterThanOrEqualTo(4),
    );
  });

  testWidgets('a token in a paragraph reads as part of the paragraph', (
    tester,
  ) async {
    await tester.pumpWidget(app('run `npm` now\n'));
    await tester.pumpAndSettle();

    final (container, text) = chipOf(tester, 'npm');

    expect(text.style?.fontSize, 14);
    expect(text.style?.fontFamily, 'Menlo');
    final padding = container.padding! as EdgeInsets;
    expect(padding.left, closeTo(14 * 0.3, 0.01));
    expect(padding.top, closeTo(14 * 0.1, 0.01));
  });
}
