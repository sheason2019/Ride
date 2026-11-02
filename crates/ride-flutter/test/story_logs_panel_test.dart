import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:ride_gui/app_state.dart';
import 'package:ride_gui/forms/story_logs_panel.dart';
import 'package:ride_gui/l10n/l10n.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  testWidgets('the panel loads its first page and shows the empty state', (
    tester,
  ) async {
    // A Ride without a bridge answers nothing, like a closed connection; the
    // panel must still settle into its empty state instead of failing.
    final ride = Ride();
    await tester.pumpWidget(
      FluentApp(
        locale: const Locale('en'),
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: ScaffoldPage(
          content: SingleChildScrollView(
            child: StoryLogsPanel(ride: ride, narratorId: 'missing'),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(tester.takeException(), isNull);
    expect(find.text('No entries yet.'), findsOneWidget);
  });

  group('labels', () {
    late AppLocalizations en;
    late AppLocalizations zh;

    setUpAll(() async {
      en = await AppLocalizations.delegate.load(const Locale('en'));
      zh = await AppLocalizations.delegate.load(const Locale('zh'));
    });

    test('kind labels follow the locale and keep unknown values', () {
      expect(kindLabel(en, 'choice'), 'Choice');
      expect(kindLabel(en, 'beat'), 'Beat');
      expect(kindLabel(en, 'state'), 'State');
      expect(kindLabel(zh, 'choice'), '选择');
      expect(kindLabel(zh, 'state'), '状态');
      expect(kindLabel(en, 'custom'), 'custom');
    });

    test('source labels follow the locale and keep unknown values', () {
      expect(sourceLabel(en, 'choice'), 'Recorded automatically');
      expect(sourceLabel(en, 'narrator'), 'Written by the Narrator');
      expect(sourceLabel(en, 'user'), 'Written by you');
      expect(sourceLabel(zh, 'narrator'), '叙述者记录');
      expect(sourceLabel(zh, 'user'), '你记录的');
      expect(sourceLabel(en, 'custom'), 'custom');
    });
  });

  test('a page reads its entries and next cursor', () {
    final page = parseLogPage({
      'entries': [
        {
          'id': 'second',
          'kind': 'beat',
          'title': 'Second',
          'body': 'Body',
          'source': 'user',
          'created_at': '2026-10-20T00:00:00Z',
          'seen_at': '2026-10-20T00:00:00Z',
        },
        {'id': 'first'},
      ],
      'next_before': 'first',
    });
    expect(page.entries.length, 2);
    expect(page.entries.first['id'], 'second');
    expect(page.entries.last['id'], 'first');
    expect(page.nextBefore, 'first');

    final empty = parseLogPage({});
    expect(empty.entries, isEmpty);
    expect(empty.nextBefore, isNull);

    final noCursor = parseLogPage({'entries': const [], 'next_before': null});
    expect(noCursor.nextBefore, isNull);
  });

  test('times are local MM-DD HH:mm, with nothing for garbage', () {
    final local = DateTime(2026, 3, 9, 7, 5);
    expect(logTimeLabel(local.toUtc().toIso8601String()), '03-09 07:05');
    expect(logTimeLabel(null), '');
    expect(logTimeLabel('nonsense'), '');
    expect(logTimeLabel(42), '');
  });
}
