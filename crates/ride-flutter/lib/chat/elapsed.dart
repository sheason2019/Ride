/// How long something took, in the unit that reads best: milliseconds under a
/// second, then seconds with one decimal, minutes and hours, each with the
/// next unit under it while it has one.
String formatElapsed(int ms) {
  if (ms < 1000) return '${ms}ms';
  final seconds = ms ~/ 1000;
  if (seconds < 60) {
    final tenths = ms ~/ 100;
    return '${(tenths / 10).toStringAsFixed(1)}s';
  }
  final minutes = seconds ~/ 60;
  if (minutes < 60) {
    final rest = seconds % 60;
    return rest == 0 ? '${minutes}m' : '${minutes}m ${rest}s';
  }
  final hours = minutes ~/ 60;
  final rest = minutes % 60;
  return rest == 0 ? '${hours}h' : '${hours}h ${rest}m';
}
