import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter/rendering.dart';

/// Which side of the header the chevron stands on: a transcript block leads
/// with it, a settings card trails with it.
enum ChevronSide { leading, trailing }

/// A header that opens and closes what stands under it: a chevron, the
/// header's own content, and the block it reveals. Every disclosure — a
/// thought, a tool call, a settings card — is this one shape, so a click on
/// any of them reads and behaves the same.
class Disclosure extends StatefulWidget {
  const Disclosure({
    super.key,
    required this.open,
    required this.onToggle,
    this.header = const [],
    this.body,
    this.chevron = ChevronSide.leading,
    this.headerPadding = const EdgeInsets.symmetric(vertical: 2),
    this.bodyPadding = const EdgeInsets.only(left: 20, top: 4),
  });

  final bool open;
  final VoidCallback onToggle;

  /// What stands beside the chevron: the row's icon, name and facts.
  final List<Widget> header;

  /// The block under the header, drawn while open.
  final Widget? body;

  final ChevronSide chevron;

  /// The space the header takes around itself, and where the body starts.
  final EdgeInsetsGeometry headerPadding;
  final EdgeInsetsGeometry bodyPadding;

  @override
  State<Disclosure> createState() => _DisclosureState();
}

class _DisclosureState extends State<Disclosure> {
  /// The header itself: the thing that must stay where the reader clicked.
  final _header = GlobalKey();

  /// How many frames a correction is followed: a list can correct its offset
  /// over more than one layout when a row changes height, and the reader
  /// must not see any of it.
  static const _settleFrames = 6;

  @override
  Widget build(BuildContext context) {
    final muted = FluentTheme.of(context).resources.textFillColorSecondary;
    final mark = AnimatedRotation(
      turns: widget.open ? 0.5 : 0,
      duration: const Duration(milliseconds: 150),
      child: Icon(
        FluentIcons.chevron_down,
        size: 12,
        color: muted,
      ),
    );
    const gap = SizedBox(width: 8);
    final body = widget.body;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        MouseRegion(
          cursor: SystemMouseCursors.click,
          child: GestureDetector(
            behavior: HitTestBehavior.opaque,
            onTap: _toggle,
            child: Padding(
              key: _header,
              padding: widget.headerPadding,
              child: Row(
                children: [
                  if (widget.chevron == ChevronSide.leading) ...[mark, gap],
                  ...widget.header,
                  if (widget.chevron == ChevronSide.trailing) ...[gap, mark],
                ],
              ),
            ),
          ),
        ),
        if (widget.open && body != null)
          Padding(padding: widget.bodyPadding, child: body),
      ],
    );
  }

  /// Toggles and holds the header where the reader sees it: a block that
  /// changes height under the pointer must not carry the page with it.
  ///
  /// The hold is handed to the scroll position before the row changes, so a
  /// list that moves the row while laying it out can be corrected in that
  /// same layout — a correction after the frame is painted reads as a flash.
  void _toggle() {
    final position = Scrollable.maybeOf(context)?.position;
    final host = position is AnchorHost ? position as AnchorHost : null;
    final held = position == null ? null : _top();
    // The anchor is measured in content coordinates: during layout a size
    // cannot be read, and a list shifts a row by changing that offset.
    final content = _contentTop();
    if (host != null && content != null) {
      host.anchor = AnchorHold(held: content, top: _contentTop);
    }
    widget.onToggle();
    if (position == null || held == null) return;
    _settle(position, host, held, _settleFrames);
  }

  /// Corrects the offset once the layout has changed, and again for each
  /// frame that moves the header: a list that needs several passes to
  /// measure a taller row would otherwise end up scrolled.
  void _settle(
    ScrollPosition position,
    AnchorHost? host,
    double held,
    int tries,
  ) {
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted || !position.hasContentDimensions) {
        host?.anchor = null;
        return;
      }
      final now = _top();
      if (now != null) {
        final delta = now - held;
        if (delta.abs() >= 0.5) {
          final target = (position.pixels + delta)
              .clamp(position.minScrollExtent, position.maxScrollExtent)
              .toDouble();
          if ((position.pixels - target).abs() >= 0.5) {
            position.jumpTo(target);
          }
        }
      }
      if (tries > 1) {
        _settle(position, host, held, tries - 1);
      } else {
        host?.anchor = null;
      }
    });
  }

  /// Where the header's top edge is on screen.
  double? _top() {
    final context = _header.currentContext;
    if (context == null || !context.mounted) return null;
    final box = context.findRenderObject();
    if (box is! RenderBox || !box.attached) return null;
    return box.localToGlobal(Offset.zero).dy;
  }

  /// Where the header's top edge is in the list's content: what a list
  /// changes when it shifts a row, and what can be read while it lays out.
  /// Only parent-data offsets are used — sizes are not readable then.
  double? _contentTop() {
    final context = _header.currentContext;
    if (context == null || !context.mounted) return null;
    final start = context.findRenderObject();
    if (start == null || !start.attached) return null;
    RenderObject node = start;
    var top = 0.0;
    while (true) {
      final parent = node.parent;
      if (parent == null) return null;
      final data = node.parentData;
      if (parent is RenderSliverMultiBoxAdaptor) {
        if (data is SliverMultiBoxAdaptorParentData &&
            data.layoutOffset != null) {
          return top + data.layoutOffset!;
        }
        return null;
      }
      if (data is BoxParentData) top += data.offset.dy;
      node = parent;
    }
  }
}

/// A scroll position that can hold a disclosure's header where the reader
/// clicked it, corrected while the frame is laid out so no frame paints the
/// move. A list may shift a row's layout offset while measuring the height a
/// disclosure changed, before any scroll correction could see it.
abstract interface class AnchorHost {
  AnchorHold? anchor;
}

/// Where a disclosure's header was, and where it is now: the first in the
/// list's content, the second as it is measured while the list lays out.
///
/// `applied` is how much of the move has already been taken by a layout pass,
/// so a row measured over several passes is corrected once, not once per pass.
class AnchorHold {
  AnchorHold({required this.held, required this.top});

  final double held;
  final double? Function() top;
  double applied = 0;
}
