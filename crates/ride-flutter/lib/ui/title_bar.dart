import 'dart:io';

import 'package:fluent_ui/fluent_ui.dart';

import '../app/window.dart';
import '../app_state.dart';
import '../errors.dart';
import '../l10n/l10n.dart';
import '../theme.dart';

class RideTitleBar extends StatefulWidget {
  const RideTitleBar({
    super.key,
    required this.ride,
    this.fullscreen = false,
    this.maskTrafficLights = false,
  });

  final Ride ride;
  final bool fullscreen;

  /// Set once the window starts leaving fullscreen, before the lights return.
  final bool maskTrafficLights;

  @override
  State<RideTitleBar> createState() => _RideTitleBarState();
}

class _RideTitleBarState extends State<RideTitleBar>
    with SingleTickerProviderStateMixin {
  /// 1 while the traffic-light inset holds, 0 once fullscreen hides it.
  late final AnimationController _inset = AnimationController(
    vsync: this,
    duration: const Duration(milliseconds: 220),
    value: widget.fullscreen ? 0 : 1,
  );
  late final Animation<double> _slide = CurvedAnimation(
    parent: _inset,
    curve: Curves.ease,
  );

  @override
  void didUpdateWidget(RideTitleBar oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.fullscreen != oldWidget.fullscreen) {
      // Starting a ticker during build backdates it to the current frame, and
      // the engine can pause frames across the native fullscreen transition.
      // The first tick after that gap would then jump past the whole duration.
      final target = widget.fullscreen ? 0.0 : 1.0;
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted) _inset.animateTo(target);
      });
    }
  }

  @override
  void dispose() {
    _inset.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final theme = FluentTheme.of(context);
    final mac = Platform.isMacOS;
    final narrow = MediaQuery.sizeOf(context).width < narrowLayoutWidth;
    final shown = narrow ? widget.ride.drawerShown : widget.ride.sidebarShown;
    final shortcut = mac ? 'Cmd+B' : 'Ctrl+B';
    final toggle = SizedBox(
      width: 30,
      height: 30,
      child: IconButton(
        icon: const Icon(FluentIcons.global_nav_button, size: 16),
        onPressed: narrow
            ? widget.ride.toggleDrawer
            : () => reportFailure(context, widget.ride.toggleSidebar()),
        style: flatIconButtonStyle,
      ),
    );
    // Boot renders above the Navigator, where no Overlay exists for the
    // tooltip to live in.
    final tip = Overlay.maybeOf(context) == null
        ? toggle
        : Tooltip(
            message: shown
                ? (narrow ? l10n.closeSidebar : l10n.hideSidebar(shortcut))
                : (narrow ? l10n.openSidebar : l10n.showSidebar(shortcut)),
            child: toggle,
          );
    final lead = Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        tip,
        const SizedBox(width: 4),
        const Text('Ride', style: TextStyle(fontSize: 12.5)),
      ],
    );
    return Container(
      height: rideTitleBarHeight,
      decoration: BoxDecoration(
        color: theme.chromeColor,
        border: Border(bottom: BorderSide(color: theme.hairlineColor)),
      ),
      child: Stack(
        children: [
          // The drag surface stays put so the bar can be grabbed anywhere.
          Positioned.fill(
            child: GestureDetector(
              behavior: HitTestBehavior.opaque,
              onPanStart: (_) => startWindowDrag(),
              onDoubleTap: toggleMaximize,
            ),
          ),
          Positioned(
            left: 6,
            top: 0,
            bottom: 0,
            child: AnimatedBuilder(
              animation: _slide,
              builder: (context, child) => Transform.translate(
                // Fullscreen hides the lights, so the lead slides over the
                // inset instead of the row being relaid out each frame.
                offset: Offset(mac ? 72 * _slide.value : 0, 0),
                child: child,
              ),
              child: lead,
            ),
          ),
          if (!mac)
            const Positioned(
              right: 0,
              top: 0,
              child: Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  _WindowButton(
                    kind: 'minimize',
                    icon: WindowsIcons.chrome_minimize,
                    onTap: minimizeWindow,
                  ),
                  _WindowButton(
                    kind: 'maximize',
                    icon: WindowsIcons.chrome_maximize,
                    onTap: toggleMaximize,
                  ),
                  _WindowButton(
                    kind: 'close',
                    icon: WindowsIcons.chrome_close,
                    onTap: closeWindow,
                  ),
                ],
              ),
            ),
          // An opaque ground under the lights, so the brand emerging from
          // fullscreen slides out from beneath it instead of crossing them.
          if (mac && (!widget.fullscreen || widget.maskTrafficLights))
            Positioned(
              left: 0,
              top: 0,
              bottom: 0,
              width: 78,
              child: IgnorePointer(child: ColoredBox(color: theme.chromeColor)),
            ),
        ],
      ),
    );
  }
}

class _WindowButton extends StatefulWidget {
  const _WindowButton({
    required this.kind,
    required this.icon,
    required this.onTap,
  });

  final String kind;
  final IconData icon;
  final VoidCallback onTap;

  @override
  State<_WindowButton> createState() => _WindowButtonState();
}

class _WindowButtonState extends State<_WindowButton> {
  bool _hover = false;

  @override
  Widget build(BuildContext context) {
    return ValueListenableBuilder<String?>(
      valueListenable: captionHover,
      builder: (context, nativeHover, _) {
        final hover = _hover || nativeHover == widget.kind;
        final background = ButtonThemeData.buttonColor(context, <WidgetState>{
          if (hover) WidgetState.hovered,
        }, transparentWhenNone: true);
        return MouseRegion(
          cursor: SystemMouseCursors.click,
          onEnter: (_) => setState(() => _hover = true),
          onExit: (_) => setState(() => _hover = false),
          child: GestureDetector(
            behavior: HitTestBehavior.opaque,
            onTap: widget.onTap,
            child: Container(
              width: 46,
              height: 34,
              alignment: Alignment.center,
              color: background,
              child: Icon(widget.icon, size: 10),
            ),
          ),
        );
      },
    );
  }
}
