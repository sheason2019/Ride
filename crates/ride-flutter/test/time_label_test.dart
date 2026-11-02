import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:ride_gui/l10n/l10n.dart';
import 'package:ride_gui/ui/time_label.dart';

Future<List<String>> _labels(
  WidgetTester tester,
  Locale locale, {
  required List<DateTime> times,
}) async {
  final now = DateTime(2026, 10, 31, 12);
  final out = <String>[];
  await tester.pumpWidget(
    FluentApp(
      locale: locale,
      localizationsDelegates: AppLocalizations.localizationsDelegates,
      supportedLocales: AppLocalizations.supportedLocales,
      home: Builder(
        builder: (context) {
          out.addAll([
            for (final at in times)
              conversationTimeLabel(context, at, now: now),
          ]);
          return const SizedBox.shrink();
        },
      ),
    ),
  );
  await tester.pumpAndSettle();
  return out;
}

void main() {
  final times = [
    DateTime(2026, 10, 31, 9, 5),
    DateTime(2026, 10, 30, 22, 0),
    DateTime(2026, 10, 28, 8, 0),
    DateTime(2026, 10, 1, 8, 0),
    DateTime(2025, 12, 31, 8, 0),
  ];

  testWidgets('a conversation reads as WeChat reads it, in Chinese', (
    tester,
  ) async {
    final labels = await _labels(tester, const Locale('zh'), times: times);
    expect(labels, ['09:05', '昨天', '星期三', '10月1日', '2025/12/31']);
  });

  testWidgets('a conversation reads as WeChat reads it, in English', (
    tester,
  ) async {
    final labels = await _labels(tester, const Locale('en'), times: times);
    expect(labels, ['09:05', 'Yesterday', 'Wednesday', 'Oct 1', '12/31/2025']);
  });
}
