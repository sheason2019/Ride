import 'dart:async';

import 'package:fluent_ui/fluent_ui.dart';

import '../chat/elapsed.dart';
import '../l10n/l10n.dart';

/// How long something has been running, ticking while it runs: hidden under
/// a second, where the tick has nothing to show yet.
class ElapsedTime extends StatefulWidget {
  const ElapsedTime({
    super.key,
    required this.ms,
    required this.running,
    this.since,
    this.style,
  });

  final int ms;
  final bool running;

  /// When it began, for one still running.
  final DateTime? since;

  final TextStyle? style;

  @override
  State<ElapsedTime> createState() => _ElapsedTimeState();
}

class _ElapsedTimeState extends State<ElapsedTime> {
  Timer? _tick;

  @override
  void initState() {
    super.initState();
    _follow();
  }

  @override
  void didUpdateWidget(ElapsedTime old) {
    super.didUpdateWidget(old);
    _follow();
  }

  void _follow() {
    _tick?.cancel();
    _tick = widget.running
        ? Timer.periodic(
            const Duration(milliseconds: 100),
            (_) => setState(() {}),
          )
        : null;
  }

  @override
  void dispose() {
    _tick?.cancel();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final since = widget.since;
    final ms = widget.running && since != null
        ? DateTime.now().difference(since).inMilliseconds
        : widget.ms;
    if (widget.running && ms < 1000) return const SizedBox.shrink();
    return Text(
      context.l10n.elapsedTime(formatElapsed(ms)),
      style:
          widget.style ??
          TextStyle(
            fontSize: 11.5,
            color: FluentTheme.of(context).resources.textFillColorSecondary,
          ),
    );
  }
}
