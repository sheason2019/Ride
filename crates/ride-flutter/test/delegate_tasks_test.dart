import 'package:flutter_test/flutter_test.dart';
import 'package:ride_gui/chat/delegate_tasks.dart';

Map<String, dynamic> call(
  String id, {
  required String since,
  String? agent,
  String kind = 'sub_agent',
  String label = 'work on it',
}) => {'id': id, 'kind': kind, 'label': label, 'since': since, 'agent': ?agent};

void main() {
  test('one row per sub-agent, clocked from its oldest running call', () {
    final rows = taskRows([
      call('a1', agent: 'scout', since: '2026-11-02T00:00:10Z'),
      call('b1', agent: 'writer', since: '2026-11-02T00:00:05Z'),
      call('a2', agent: 'scout', since: '2026-11-02T00:00:30Z'),
      call('a3', agent: 'scout', since: '2026-11-02T00:00:20Z'),
    ]);
    expect(rows, hasLength(2));
    expect(rows[0].agent, 'scout');
    expect(rows[0].label, 'scout');
    expect(rows[0].id, 'a1');
    expect(rows[0].kind, 'sub_agent');
    expect(rows[0].since, DateTime.utc(2026, 11, 2, 0, 0, 10).toLocal());
    expect(rows[1].agent, 'writer');
    expect(rows[1].since, DateTime.utc(2026, 11, 2, 0, 0, 5).toLocal());
  });

  test('a call without an agent keeps a row of its own', () {
    final rows = taskRows([
      call(
        'c1',
        kind: 'bash',
        label: 'cargo check',
        since: '2026-11-02T00:00:00Z',
      ),
      call('a1', agent: 'scout', since: '2026-11-02T00:00:20Z'),
      call('c2', kind: 'bash', label: 'ls', since: '2026-11-02T00:00:05Z'),
    ]);
    expect(rows, hasLength(3));
    expect(rows.map((row) => row.id), ['c1', 'a1', 'c2']);
    expect(rows[0].agent, isNull);
    expect(rows[0].label, 'cargo check');
    expect(rows[2].agent, isNull);
  });

  test('rows come in the order the tasks first name them', () {
    final rows = taskRows([
      call('c1', kind: 'bash', label: 'ls', since: '2026-11-02T00:00:00Z'),
      call('a1', agent: 'scout', since: '2026-11-02T00:00:10Z'),
      call('b1', agent: 'writer', since: '2026-11-02T00:00:05Z'),
    ]);
    expect(rows.map((row) => row.id), ['c1', 'a1', 'b1']);
  });
}
