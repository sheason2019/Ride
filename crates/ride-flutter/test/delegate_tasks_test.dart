import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:ride_gui/app_state.dart';
import 'package:ride_gui/chat/composer.dart';
import 'package:ride_gui/chat/delegate_tasks.dart';
import 'package:ride_gui/l10n/l10n.dart';

Ride _ride({required List<Map<String, dynamic>> agents, String? selected}) {
  return Ride()
    ..stubCommands()
    ..selected = selected ?? 'a1'
    ..agents = agents;
}

Map<String, dynamic> _agent(
  String id, {
  String? parent,
  bool busy = false,
  String failed = '',
  String seenAt = '2026-11-17T07:00:00Z',
}) => {
  'id': id,
  'name': id,
  'parent_id': parent,
  'busy': busy,
  'failed': failed,
  'seen_at': seenAt,
};

List<String> _names(List<TaskRow> rows) => [for (final row in rows) row.name];

void main() {
  group('taskRows', () {
    test('names the conversation\'s own sub-agents at work, and no one else\'s', () {
      final ride = _ride(
        agents: [
          _agent('a1', busy: true),
          _agent('scout', parent: 'a1', busy: true),
          _agent('scribe', parent: 'a1', busy: true),
          // At rest: a sub-agent stays open after its task, so an idle row
          // would sit in the list saying nothing.
          _agent('sleeper', parent: 'a1'),
          // Another conversation's sub-agent: the listing carries every open
          // one, and only this tree's are this screen's business.
          _agent('b1', busy: true),
          _agent('theirs', parent: 'b1', busy: true),
        ],
      );

      expect(_names(taskRows(ride, ride.agents)), ['scout', 'scribe']);
    });

    test('follows the tree up, so a grandchild counts as the root\'s', () {
      final ride = _ride(
        agents: [
          _agent('a1', busy: true),
          _agent('scout', parent: 'a1', busy: true),
          _agent('reader', parent: 'scout', busy: true),
        ],
      );

      expect(_names(taskRows(ride, ride.agents)), ['scout', 'reader']);
    });

    test('counts a failed row still, at rest or not', () {
      final ride = _ride(
        agents: [
          _agent('a1'),
          _agent('scout', parent: 'a1', failed: 'no credit'),
        ],
      );

      final rows = taskRows(ride, ride.agents);
      expect(_names(rows), ['scout']);
      expect(rows.single.failed, isTrue);
    });

    test('leads with the oldest', () {
      final ride = _ride(
        agents: [
          _agent('a1'),
          _agent('late', parent: 'a1', busy: true, seenAt: '2026-11-17T07:30:00Z'),
          _agent('early', parent: 'a1', busy: true, seenAt: '2026-11-17T07:10:00Z'),
        ],
      );

      expect(_names(taskRows(ride, ride.agents)), ['early', 'late']);
    });

    test('says nothing on the new-session page', () {
      final ride = _ride(agents: [_agent('scout', parent: 'a1', busy: true)])
        ..selected = null;

      expect(taskRows(ride, ride.agents), isEmpty);
    });
  });

  testWidgets('the composer shows the count while a sub-agent works', (tester) async {
    final ride = _ride(
      agents: [
        _agent('a1', busy: true),
        _agent('scout', parent: 'a1', busy: true),
      ],
    );
    final text = TextEditingController();
    final focus = FocusNode();
    addTearDown(text.dispose);
    addTearDown(focus.dispose);

    Future<void> pump() async {
      await tester.pumpWidget(
        FluentApp(
          locale: const Locale('en'),
          localizationsDelegates: AppLocalizations.localizationsDelegates,
          supportedLocales: AppLocalizations.supportedLocales,
          home: ScaffoldPage(
            content: Composer(
              ride: ride,
              text: text,
              focus: focus,
              busy: true,
              attachments: const [],
              onAttach: () async {},
              onRemove: (_) {},
              onSubmit: () async {},
              onComplete: (_) {},
              onTakeBack: () async {},
              onInterrupt: () {},
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
    }

    await pump();
    expect(find.text('Background tasks 1'), findsOneWidget);

    // The sub-agent settles: the tag goes with the last row it stood for.
    ride.agents = [
      _agent('a1', busy: true),
      _agent('scout', parent: 'a1'),
    ];
    await pump();
    expect(find.text('Background tasks 1'), findsNothing);

    // Another conversation delegating puts no count on this one's composer.
    ride.agents = [
      _agent('a1', busy: true),
      _agent('b1', busy: true),
      _agent('theirs', parent: 'b1', busy: true),
    ];
    await pump();
    expect(find.text('Background tasks 1'), findsNothing);
  });
}
