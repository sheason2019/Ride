import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:ride_gui/app_state.dart';
import 'package:ride_gui/chat/chat_row.dart';

import 'support/view.dart';

/// A row whose only part is a fenced block with one line far wider than any
/// column: the shape that used to run off the screen.
Widget app(String code, {double width = 520}) {
  return FluentApp(
    home: ScaffoldPage(
      content: Center(
        child: SizedBox(
          width: width,
          child: ChatRow(
            ride: Ride(),
            row: rowOf({
              'id': 'r0',
              'role': 'assistant',
              'parts': [
                {'kind': 'markdown', 'text': '```bash\n$code\n```'},
              ],
            }),
          ),
        ),
      ),
    ),
  );
}

void main() {
  testWidgets('a code block wider than the column wraps instead of leaving', (
    tester,
  ) async {
    final long = 'echo ${'abcdefghij' * 40}';
    await tester.pumpWidget(app(long));
    await tester.pumpAndSettle();

    expect(tester.takeException(), isNull);
    // The code is drawn as one text run, laid out inside the column: a line
    // that wraps is taller than a single line, and no wider than the column
    // it wraps in.
    final text = find.byType(SelectableText);
    expect(text, findsOneWidget);
    final size = tester.getSize(text);
    expect(size.width, lessThanOrEqualTo(520));
    // A line that wrapped is taller than one line.
    expect(size.height, greaterThan(20));
  });
}
