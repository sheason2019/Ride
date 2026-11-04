import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:ride_gui/app_state.dart';
import 'package:ride_gui/chat/markdown.dart';

/// What one frame of a streamed answer costs the screen.
///
/// A streamed reply replaces its text once a frame, so whatever the renderer
/// does with that text it does sixty times a second. A renderer that parses the
/// whole answer again each time puts the parser in the frame loop: measured
/// here, that was 14.7ms a frame — most of the 16.7ms a frame has — on an
/// answer of eight hundred characters, and a real answer is longer.
///
/// The number below is deliberately loose. It is not a benchmark: it is the
/// line between a renderer that keeps what it has parsed and one that throws
/// it away, and only the second kind crosses it.
void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  final seed = StringBuffer()
    ..writeln('## A heading')
    ..writeln()
    ..writeln('Some prose that keeps going, with `inline code` in it.')
    ..writeln()
    ..writeln('- one')
    ..writeln('- two')
    ..writeln()
    ..writeln('```')
    ..writeln('let x = 1;')
    ..writeln('```')
    ..writeln();

  testWidgets('a streamed answer costs a fraction of a frame', (tester) async {
    Widget answer(String text) => FluentApp(
      theme: FluentThemeData.light(),
      home: ScaffoldPage(
        content: Builder(
          builder: (context) => markdownBody(
            context: context,
            text: text,
            styleSheet: markdownStyle(context),
            ride: Ride(),
          ),
        ),
      ),
    );

    final text = StringBuffer(seed.toString());
    await tester.pumpWidget(answer(text.toString()));

    const tokens = 120;
    final total = Stopwatch()..start();
    for (var at = 0; at < tokens; at++) {
      text.write('token ');
      await tester.pumpWidget(answer(text.toString()));
    }
    total.stop();
    final each = total.elapsed ~/ tokens;

    expect(
      each,
      lessThan(const Duration(milliseconds: 8)),
      reason:
          'a streamed frame took $each of the 16.7ms a frame has: the '
          'renderer is parsing the whole answer again on every token',
    );
  });
}
