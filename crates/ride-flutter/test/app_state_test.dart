import 'package:flutter_test/flutter_test.dart';
import 'package:ride_gui/app_state.dart';

void main() {
  test('a switch never reuses the token it is leaving', () {
    expect(
      Ride.resolvedToken(token: null, saved: 'remote', useSaved: false),
      isNull,
    );
    expect(
      Ride.resolvedToken(token: null, saved: 'remote', useSaved: true),
      'remote',
    );
    expect(
      Ride.resolvedToken(token: 'new', saved: 'old', useSaved: false),
      'new',
    );
  });
}
