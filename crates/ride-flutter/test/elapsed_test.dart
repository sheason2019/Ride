import 'package:flutter_test/flutter_test.dart';
import 'package:ride_gui/chat/elapsed.dart';

void main() {
  test('elapsed times use the unit that reads best', () {
    expect(formatElapsed(0), '0ms');
    expect(formatElapsed(650), '650ms');
    expect(formatElapsed(1500), '1.5s');
    expect(formatElapsed(59900), '59.9s');
    expect(formatElapsed(60000), '1m');
    expect(formatElapsed(203000), '3m 23s');
    expect(formatElapsed(3600000), '1h');
    expect(formatElapsed(3900000), '1h 5m');
    expect(formatElapsed(86400000), '24h');
  });
}
