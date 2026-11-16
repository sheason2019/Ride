import 'dart:ui' show AppLifecycleState;

import 'package:flutter/foundation.dart';

/// Says when coming back to the front is a redial.
///
/// A backgrounded app stops reading its socket, and neither side reports it:
/// the connection stays open, its frames are buffered, every await stays
/// pending. This is the only signal there is.
///
/// `paused` is the state that means it. A desktop never reports it — losing
/// focus is `inactive`, minimizing is `hidden`, and both go on reading — so a
/// desktop link keeps the heartbeat it has, and a redial on every blur would
/// cost a re-sync each time the user clicked another window.
class Resume {
  Resume({required this.redial});

  /// What coming back does: redial the daemon.
  final VoidCallback redial;

  /// Whether this app was put in the background since it was last in front.
  bool _wasAway = false;

  /// Takes one lifecycle change, redialing when it is a return.
  void take(AppLifecycleState state) {
    switch (state) {
      case AppLifecycleState.paused:
        _wasAway = true;
      case AppLifecycleState.resumed when _wasAway:
        _wasAway = false;
        redial();
      case AppLifecycleState.resumed ||
          AppLifecycleState.inactive ||
          AppLifecycleState.hidden ||
          AppLifecycleState.detached:
        break;
    }
  }
}
