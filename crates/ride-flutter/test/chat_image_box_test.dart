import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:ride_gui/app_state.dart';
import 'package:ride_gui/chat/chat_row.dart';
import 'package:ride_gui/l10n/l10n.dart';

import 'support/view.dart';

/// A 1x1 transparent PNG.
const _png =
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAAC0lEQVR4nGNgAAIA'
    'AAUAAXpeqz8AAAAASUVORK5CYII=';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  Map<String, dynamic> row(String url, {int? width, int? height}) => {
    'id': 'r0',
    'role': 'assistant',
    'parts': [
      {
        'kind': 'image',
        'url': url,
        'alt': '',
        'width': width,
        'height': height,
      },
    ],
    'images': const [],
  };

  Widget app(Ride ride, Widget child) {
    return FluentApp(
      localizationsDelegates: AppLocalizations.localizationsDelegates,
      supportedLocales: AppLocalizations.supportedLocales,
      home: ScaffoldPage(
        content: ListenableBuilder(
          listenable: ride,
          builder: (context, _) => SingleChildScrollView(child: child),
        ),
      ),
    );
  }

  testWidgets('recreating the row keeps the ratio first chosen', (
    tester,
  ) async {
    final ride = Ride();
    await tester.pumpWidget(
      app(
        ride,
        ChatRow(
          key: const ValueKey('a'),
          ride: ride,
          row: rowOf(row('asset:0199aaaa-0000-7000-8000-000000000002')),
        ),
      ),
    );
    await tester.pumpAndSettle();
    final before = tester.getSize(find.byType(ChatRow)).height;

    // The row is read again with a size: the box keeps the ratio it was
    // first laid out at, so the list never corrects its offset.
    await tester.pumpWidget(
      app(
        ride,
        ChatRow(
          key: const ValueKey('b'),
          ride: ride,
          row: rowOf(
            row(
              'asset:0199aaaa-0000-7000-8000-000000000002',
              width: 4000,
              height: 1000,
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(tester.getSize(find.byType(ChatRow)).height, before);
  });

  testWidgets('a size known before the first layout shapes the box', (
    tester,
  ) async {
    final ride = Ride();
    await tester.pumpWidget(
      app(
        ride,
        ChatRow(
          key: const ValueKey('a'),
          ride: ride,
          row: rowOf(
            row(
              'asset:0199aaaa-0000-7000-8000-000000000003',
              width: 4000,
              height: 1000,
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    // Wide image: far shorter than the 3:2 default would be.
    expect(tester.getSize(find.byType(ChatRow)).height, lessThan(300));
  });

  testWidgets('a reference that fails to resolve keeps its reserved box', (
    tester,
  ) async {
    final ride = Ride();
    await tester.pumpWidget(
      app(
        ride,
        ChatRow(
          key: const ValueKey('a'),
          ride: ride,
          row: rowOf(
            row(
              'asset:0199aaaa-0000-7000-8000-000000000004',
              width: 4000,
              height: 1000,
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    // Collapsing to the alt text would leave only the row's padding; the
    // failed image must read as a card, not a blank area with a stray caption.
    expect(tester.getSize(find.byType(ChatRow)).height, greaterThan(150));
    expect(find.byIcon(FluentIcons.picture), findsOneWidget);
  });

  testWidgets('an attachment is a square slot above the message', (
    tester,
  ) async {
    final ride = Ride();
    final sent = {
      'id': 'r0',
      'role': 'user',
      'parts': [
        {'kind': 'text', 'text': '这是我昨天吃的午饭'},
      ],
      'images': ['data:image/png;base64,$_png'],
    };
    await tester.pumpWidget(
      app(
        ride,
        ChatRow(key: const ValueKey('a'), ride: ride, row: rowOf(sent)),
      ),
    );
    await tester.pumpAndSettle();

    // The slot holds its square box from the first frame, before the bytes
    // are decoded: the row's height never depends on the decode.
    final slot = tester.getRect(find.byKey(const ValueKey('attachment:0')));
    expect(slot.width, 72);
    expect(slot.height, 72, reason: 'an attachment is shown 1:1');
    final words = tester.getRect(
      find.textContaining('这是我昨天吃的午饭', findRichText: true),
    );
    expect(
      slot.bottom,
      lessThanOrEqualTo(words.top),
      reason: 'the attachment sits above the message, not in it',
    );
  });
}
