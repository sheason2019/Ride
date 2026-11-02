import 'dart:math' as math;

import 'package:fluent_ui/fluent_ui.dart';

import '../app/window.dart';
import '../app_state.dart';
import '../theme.dart';
import 'sidebar.dart';

const _sidebarWidth = 300.0;
const _sidebarAnimation = Duration(milliseconds: 180);

class Shell extends StatelessWidget {
  const Shell({super.key, required this.ride, required this.child});

  final Ride ride;

  /// The page the router shows in the content pane.
  final Widget child;

  @override
  Widget build(BuildContext context) {
    final theme = FluentTheme.of(context);
    return LayoutBuilder(
      builder: (context, constraints) {
        if (constraints.maxWidth < narrowLayoutWidth) {
          final drawerWidth = math
              .min(_sidebarWidth, constraints.maxWidth - 48)
              .clamp(0.0, _sidebarWidth);
          return Stack(
            children: [
              Column(
                children: [
                  if (!hasTitleBar) _NarrowBar(ride: ride),
                  Expanded(child: child),
                ],
              ),
              Positioned.fill(
                child: IgnorePointer(
                  ignoring: !ride.drawerShown,
                  child: AnimatedOpacity(
                    opacity: ride.drawerShown ? 1 : 0,
                    duration: _sidebarAnimation,
                    curve: Curves.easeOutCubic,
                    child: GestureDetector(
                      behavior: HitTestBehavior.opaque,
                      onTap: ride.hideDrawer,
                      child: ColoredBox(
                        color: theme.resources.smokeFillColorDefault,
                      ),
                    ),
                  ),
                ),
              ),
              Positioned.fill(
                child: IgnorePointer(
                  ignoring: !ride.drawerShown,
                  child: ClipRect(
                    child: Align(
                      alignment: Alignment.centerLeft,
                      child: AnimatedContainer(
                        duration: _sidebarAnimation,
                        curve: Curves.easeOutCubic,
                        width: ride.drawerShown ? drawerWidth : 0,
                        decoration: BoxDecoration(
                          color: theme.chromeColor,
                          border: ride.drawerShown
                              ? Border(
                                  right: BorderSide(color: theme.hairlineColor),
                                )
                              : null,
                          boxShadow: ride.drawerShown
                              ? [
                                  BoxShadow(
                                    color: Colors.black.withValues(alpha: 0.35),
                                    blurRadius: 48,
                                    offset: const Offset(16, 0),
                                  ),
                                ]
                              : null,
                        ),
                        child: ClipRect(
                          child: OverflowBox(
                            minWidth: drawerWidth,
                            maxWidth: drawerWidth,
                            alignment: Alignment.centerLeft,
                            child: Sidebar(ride: ride, closeOnSelect: true),
                          ),
                        ),
                      ),
                    ),
                  ),
                ),
              ),
            ],
          );
        }
        return Row(
          children: [
            AnimatedContainer(
              duration: _sidebarAnimation,
              curve: Curves.easeOutCubic,
              width: ride.sidebarShown ? _sidebarWidth : 0,
              decoration: BoxDecoration(
                color: theme.chromeColor,
                border: ride.sidebarShown
                    ? Border(right: BorderSide(color: theme.hairlineColor))
                    : null,
              ),
              child: ClipRect(
                child: OverflowBox(
                  minWidth: _sidebarWidth,
                  maxWidth: _sidebarWidth,
                  alignment: Alignment.centerLeft,
                  child: Sidebar(ride: ride),
                ),
              ),
            ),
            Expanded(child: child),
          ],
        );
      },
    );
  }
}

class _NarrowBar extends StatelessWidget {
  const _NarrowBar({required this.ride});

  final Ride ride;

  @override
  Widget build(BuildContext context) {
    final theme = FluentTheme.of(context);
    return Container(
      height: 46,
      padding: const EdgeInsets.symmetric(horizontal: 6),
      decoration: BoxDecoration(
        color: theme.chromeColor,
        border: Border(bottom: BorderSide(color: theme.hairlineColor)),
      ),
      child: Row(
        children: [
          SizedBox(
            width: 34,
            height: 34,
            child: IconButton(
              icon: const Icon(FluentIcons.global_nav_button, size: 16),
              onPressed: ride.toggleDrawer,
              style: flatIconButtonStyle,
            ),
          ),
          const SizedBox(width: 4),
          const Text('Ride', style: TextStyle(fontSize: 15)),
        ],
      ),
    );
  }
}
