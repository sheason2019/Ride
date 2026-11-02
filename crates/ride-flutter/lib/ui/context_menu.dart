import 'package:fluent_ui/fluent_ui.dart';

/// Builds a menu and closes it first when the chosen action opens something
/// else: Fluent's deferred pop would otherwise cancel that route.
typedef ContextMenuBuilder = Widget Function(
  BuildContext context,
  VoidCallback close,
);

/// A widget whose menu opens at the pointer on right-click or long-press.
class ContextMenuArea extends StatefulWidget {
  const ContextMenuArea({
    super.key,
    required this.child,
    required this.menuBuilder,
  });

  final Widget child;
  final ContextMenuBuilder menuBuilder;

  @override
  State<ContextMenuArea> createState() => _ContextMenuAreaState();
}

class _ContextMenuAreaState extends State<ContextMenuArea> {
  final _controller = FlyoutController();

  void _showMenu(Offset global) {
    // The flyout is placed in its Navigator's coordinate space, not the
    // window's: the app's title bar and safe-area insets sit above it.
    final box = Navigator.of(context).context.findRenderObject();
    final position = box is RenderBox ? box.globalToLocal(global) : global;
    _controller.showFlyout<void>(
      builder: (context) => widget.menuBuilder(context, _closeMenu),
      position: position,
    );
  }

  void _closeMenu() {
    if (_controller.isOpen) _controller.forceClose();
  }

  @override
  void dispose() {
    if (_controller.isOpen) {
      final controller = _controller;
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (controller.isOpen) controller.forceClose();
        controller.dispose();
      });
    } else {
      _controller.dispose();
    }
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return FlyoutTarget(
      controller: _controller,
      child: GestureDetector(
        onSecondaryTapUp: (details) => _showMenu(details.globalPosition),
        onLongPressStart: (details) => _showMenu(details.globalPosition),
        child: widget.child,
      ),
    );
  }
}
