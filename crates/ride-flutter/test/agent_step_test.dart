import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:ride_gui/app_state.dart';

Map<String, dynamic> _record({
  String id = 'r1',
  required String state,
  required List<dynamic> content,
  String role = 'assistant',
}) {
  return {
    'id': id,
    'state': state,
    'sender': null,
    'created_at': '2026-10-27T00:00:00Z',
    'seen_at': '2026-10-27T00:00:00Z',
    'prompt': {'kind': 'provider', 'role': role, 'content': content},
  };
}

/// The parts a screen used to come in, one at a time and in order.
void _state(Ride ride, Map<String, dynamic> screen) {
  void part(String kind, Map<String, dynamic> data) {
    ride.handleEvent(
      jsonEncode({
        'type': 'step',
        'step': {'kind': kind, 'data': data},
      }),
    );
  }

  // A stream that says nothing about itself counts as open: the screens a
  // test draws are of a daemon talking, so the busy the live part carries is
  // the stream's own say — without this part, busyOf falls back to the
  // listing row and the busy never shows.
  part('sync', {
    'online': screen['online'] ?? true,
    'synced': true,
    'version': '',
    'done': 0,
    'total': 0,
  });
  // The listing and the live state live in the copy the client holds; a part
  // only says which half moved.
  ride.rowsForTest = ((screen['ids'] as List?) ?? const []).cast<String>();
  ride.live = {
    'inbox': screen['inbox'] ?? const [],
    'waiting': screen['waiting'],
    'busy': screen['busy'] ?? false,
    'calls_revision': screen['calls_revision'] ?? '',
    'started': screen['started'] ?? ((screen['ids'] as List?)?.isNotEmpty ?? false),
  };
  // The answer being written is the row a token moves, and it is named the
  // way the stream names it: the listing moved, and this row's body did.
  final writing = (screen['writing'] as Map?)?['id'];
  part('moved', {
    'listing': (screen['ids'] as List?)?.length ?? 0,
    if (writing != null) 'writing': '$writing',
  });
  part('live', const {});
}

void main() {
  // A move asks for a frame, and asking needs the binding: these are not
  // widget tests, but the same code runs.
  TestWidgetsFlutterBinding.ensureInitialized();

  test("the writing row is redrawn, and the listing stays the bridge's", () {
    final ride = Ride()..selected = 'a1';
    _state(ride, {
      'ids': ['r1'],
      
      'busy': true,
      'writing': _record(
        id: 'r2',
        state: 'writing',
        content: [
          {'type': 'text', 'text': 'hel'},
        ],
      ),
    });
    expect(ride.rowsForTest, ['r1'], reason: 'the document lists its own rows');
    expect(ride.busyOf('a1'), isTrue);
    expect(
      ride.streamingId,
      'r2',
      reason: 'the writing row is the one that follows its tokens',
    );

    _state(ride, {
      'ids': ['r1'],
      
      'busy': true,
      'writing': _record(
        id: 'r2',
        state: 'writing',
        content: [
          {'type': 'text', 'text': 'hello'},
        ],
      ),
    });
    expect(ride.rowsForTest, ['r1'], reason: 'no row is added by the screen');

    _state(ride, {
      'ids': ['r1', 'r2'],
      
    });
    expect(ride.rowsForTest, ['r1', 'r2'], reason: 'the row is the document');
    expect(ride.busyOf('a1'), isFalse);
  });

  test("the screen's busy flag drives busy", () {
    final ride = Ride()..selected = 'a1';
    _state(ride, {'ids': [], 'busy': true});
    expect(ride.busyOf('a1'), isTrue);
    _state(ride, {'ids': [], 'busy': false});
    expect(ride.busyOf('a1'), isFalse);
  });

  test('a stream that went offline hands the busy back to the listing row', () {
    final ride = Ride()..selected = 'a1';
    // The live part says busy, but the stream is down and the listing holds
    // no row for the agent: the busy the screens read is the listing's say.
    _state(ride, {'ids': [], 'busy': true, 'online': false});
    expect(ride.busyOf('a1'), isFalse);
  });

  test('a screen replaces the timeline, the inbox and the question', () {
    final ride = Ride()..selected = 'a1';
    _state(ride, {
      'ids': ['r0', 'r1'],
      
    });
    expect(ride.rowsForTest, ['r0', 'r1']);

    _state(ride, {
      'ids': ['r0'],
      'inbox': [
        {'kind': 'prompt', 'text': 'next\n[image]'},
        {'kind': 'compact', 'text': '/compact'},
      ],
      'waiting': 'q1',
      
    });

    expect(ride.rowsForTest, ['r0']);
    expect(ride.inbox, [
      {'kind': 'prompt', 'text': 'next\n[image]'},
      {'kind': 'compact', 'text': '/compact'},
    ]);
    expect(ride.waiting, 'q1');
    expect(ride.historyReady, isTrue);
  });

  test('the inbox is the list the domain sends', () {
    final ride = Ride()..selected = 'a1';
    const control = {'kind': 'control', 'action': 'story_start', 'text': ''};
    _state(ride, {'ids': [],  'inbox': const []});
    expect(ride.inbox, isEmpty);

    _state(ride, {
      'ids': [],
      
      'inbox': [control],
    });
    expect(ride.inbox, [control]);
  });

  test('a state that only grows waits for the reader to come back', () {
    final ride = Ride()..selected = 'a1';
    _state(ride, {
      'ids': ['r1'],
      
    });
    ride.setChatAtEnd(false);

    _state(ride, {
      'ids': ['r1', 'r2'],
      
    });
    // The copy lists two rows now, but the screen has not taken them: a
    // listing that only grew waits for the reader to come back to the end.
    expect(ride.rowsForTest, ['r1', 'r2'], reason: 'the copy lists both');
    expect(ride.rowCount, 1, reason: 'a row below the viewport is held');

    // A listing that lost rows is its own move, and is taken at once.
    _state(ride, {
      'ids': ['r0'],
      
    });
    expect(ride.rowCount, 1, reason: 'a rewind is taken whatever the reader does');
    expect(ride.rowsForTest, ['r0'], reason: 'the row that is left is the one listed');

    ride.setChatAtEnd(true);
    expect(ride.rowsForTest, ['r0'], reason: 'the held state was dropped with it');
  });
}
