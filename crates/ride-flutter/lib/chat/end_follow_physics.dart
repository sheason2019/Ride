import 'package:fluent_ui/fluent_ui.dart';

import '../ui/disclosure.dart' show AnchorHost;

/// How near the end still counts as the end: wide enough for a sub-pixel
/// trackpad tick, narrow enough that a deliberate scroll back does not count.
const endSlack = 8.0;

/// Keeps a following reader at the end as the content changes height, and a
/// reader who scrolled away where they are: a layout that moved the row they
/// are looking at is corrected by as much as it moved, during that same
/// layout, before anything is painted. Flutter itself only corrects the
/// leading child when rows are inserted or removed above it, not a row that
/// changes height where it stands — a long answer settling, an image
/// arriving, a block laid out again.
class EndFollowPhysics extends ClampingScrollPhysics {
  const EndFollowPhysics({
    required this.following,
    required this.anchored,
    super.parent,
  });

  final bool Function() following;

  /// The position's anchor while a disclosure is being toggled: a layout that
  /// shifts the row is corrected here, before the frame paints, rather than
  /// by a scroll correction after it.
  final AnchorHost? Function() anchored;

  @override
  EndFollowPhysics applyTo(ScrollPhysics? ancestor) => EndFollowPhysics(
    following: following,
    anchored: anchored,
    parent: buildParent(ancestor),
  );

  @override
  double adjustPositionForNewDimensions({
    required ScrollMetrics oldPosition,
    required ScrollMetrics newPosition,
    required bool isScrolling,
    required double velocity,
  }) {
    final anchor = anchored()?.anchor;
    if (anchor != null) {
      final now = anchor.top();
      if (now != null) {
        final delta = (now - anchor.held) - anchor.applied;
        if (delta.abs() >= 0.5) {
          anchor.applied += delta;
          final pixels = oldPosition.pixels + delta;
          return pixels
              .clamp(newPosition.minScrollExtent, newPosition.maxScrollExtent)
              .toDouble();
        }
      }
    }
    if (following() &&
        oldPosition.pixels >= oldPosition.maxScrollExtent - endSlack) {
      return newPosition.maxScrollExtent;
    }
    return super.adjustPositionForNewDimensions(
      oldPosition: oldPosition,
      newPosition: newPosition,
      isScrolling: isScrolling,
      velocity: velocity,
    );
  }
}
