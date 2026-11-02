import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:ride_gui/ui/disclosure.dart';

/// A page of two cards, each opened by its header, long enough to scroll.
class _Cards extends StatefulWidget {
  const _Cards();

  @override
  State<_Cards> createState() => _CardsState();
}

class _CardsState extends State<_Cards> {
  final scroll = ScrollController();
  bool open = true;
  bool pressed = false;

  @override
  void dispose() {
    scroll.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return FluentApp(
      home: ScaffoldPage(
        content: ListView(
          controller: scroll,
          children: [
            const SizedBox(height: 1000),
            Disclosure(
              open: open,
              onToggle: () => setState(() => open = !open),
              header: [
                const Text('first'),
                IconButton(
                  key: const ValueKey('delete'),
                  icon: const Icon(FluentIcons.delete),
                  onPressed: () => setState(() => pressed = true),
                ),
              ],
              body: const SizedBox(height: 300, child: Text('first body')),
            ),
            const SizedBox(height: 20),
            const Disclosure(
              open: false,
              onToggle: _nothing,
              header: [Text('second')],
              body: SizedBox(height: 300, child: Text('second body')),
            ),
            const SizedBox(height: 1000),
          ],
        ),
      ),
    );
  }
}

void _nothing() {}

void main() {
  testWidgets('a disclosure holds its header where the reader has it', (
    tester,
  ) async {
    await tester.binding.setSurfaceSize(const Size(600, 400));
    await tester.pumpWidget(const _Cards());
    final scroll = tester.widget<ListView>(find.byType(ListView)).controller!;

    scroll.jumpTo(900);
    await tester.pumpAndSettle();
    final top = tester.getTopLeft(find.text('first')).dy;
    final offset = scroll.offset;

    await tester.tap(find.text('first'));
    await tester.pumpAndSettle();
    expect(find.text('first body'), findsNothing);
    expect(tester.getTopLeft(find.text('first')).dy, closeTo(top, 0.5));
    expect(scroll.offset, offset);

    await tester.tap(find.text('first'));
    await tester.pumpAndSettle();
    expect(find.text('first body'), findsOneWidget);
    expect(tester.getTopLeft(find.text('first')).dy, closeTo(top, 0.5));
    expect(scroll.offset, offset);
  });

  testWidgets('an action in the header does not open its disclosure', (
    tester,
  ) async {
    await tester.binding.setSurfaceSize(const Size(600, 400));
    await tester.pumpWidget(const _Cards());
    await tester.pumpAndSettle();
    final scroll = tester.widget<ListView>(find.byType(ListView)).controller!;
    scroll.jumpTo(900);
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const ValueKey('delete')));
    await tester.pumpAndSettle();
    expect(find.text('first body'), findsOneWidget);
  });
}
