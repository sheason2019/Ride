import 'package:fluent_ui/fluent_ui.dart';
import 'package:go_router/go_router.dart';

import '../app_state.dart';
import '../dialogs/daemon_dialog.dart';
import '../l10n/l10n.dart';
import '../theme.dart';
import 'bundle_files.dart';
import 'sidebar_tiles.dart';

/// Starts an agent with nothing said yet: the first message makes it.
void _newAgent(BuildContext context, Ride ride) {
  ride.hideDrawer();
  ride.startNewConversation();
  context.go('/');
}

/// Brings an agent in from a bundle.
Future<void> _import(BuildContext context, Ride ride) async {
  ride.hideDrawer();
  await importBundle(context, ride);
}

/// The one way something new starts: a menu of an agent or
/// one's own or a bundle from this device.
class _NewItemButton extends StatefulWidget {
  const _NewItemButton({required this.ride});

  final Ride ride;

  @override
  State<_NewItemButton> createState() => _NewItemButtonState();
}

class _NewItemButtonState extends State<_NewItemButton> {
  final _controller = FlyoutController();

  void _show() {
    _controller.showFlyout<void>(
      placementMode: FlyoutPlacementMode.bottomRight,
      builder: _menu,
    );
  }

  void _choose(VoidCallback action) {
    // The flyout closes before the action opens a dialog or a route, whose
    // deferred pop would otherwise cancel it.
    if (_controller.isOpen) _controller.forceClose();
    action();
  }

  Widget _menu(BuildContext context) {
    final l10n = context.l10n;
    MenuFlyoutItem item({
      required IconData icon,
      required String label,
      required VoidCallback onPressed,
    }) {
      return MenuFlyoutItem(
        text: Text(label),
        leading: Icon(icon, size: 12),
        onPressed: onPressed,
      );
    }

    return MenuFlyout(
      items: [
        item(
          icon: FluentIcons.add,
          label: l10n.newAgent,
          onPressed: () => _choose(() => _newAgent(context, widget.ride)),
        ),
        item(
          icon: FluentIcons.download,
          label: l10n.importBundleAction,
          onPressed: () => _choose(() => _import(context, widget.ride)),
        ),
      ],
    );
  }

  @override
  void dispose() {
    // Closed here, not a frame later: a menu still open as the sidebar goes
    // would otherwise be removed from a navigator that is mid-transition.
    if (_controller.isOpen) _controller.forceClose();
    _controller.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return FlyoutTarget(
      controller: _controller,
      child: IconButton(
        key: const ValueKey('new:item'),
        icon: const Icon(FluentIcons.add, size: 14),
        onPressed: _show,
      ),
    );
  }
}

class Sidebar extends StatelessWidget {
  const Sidebar({super.key, required this.ride, this.closeOnSelect = false});

  final Ride ride;
  final bool closeOnSelect;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final theme = FluentTheme.of(context);
    // Inside the shell, matchedLocation names the shell route, not the page.
    final settingsShown = GoRouterState.of(context).uri.path == '/settings';
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        SizedBox(
          height: 48,
          child: Row(
            children: [
              const Spacer(),
              Padding(
                padding: const EdgeInsets.only(right: 8),
                child: _NewItemButton(ride: ride),
              ),
            ],
          ),
        ),
        lineDivider,
        Expanded(
          child: ListView(
            padding: const EdgeInsets.fromLTRB(8, 8, 8, 0),
            children: [
              // The listing carries the sub-agents a screen watches running
              // beside its own conversation; this sidebar lists the
              // workspace's conversations, so only the top-level rows belong.
              for (final agent in ride.agents)
                if (agent['parent_id'] == null)
                  AgentTile(
                    ride: ride,
                    agent: agent,
                    closeOnSelect: closeOnSelect,
                  ),
            ],
          ),
        ),
        lineDivider,
        Padding(
          padding: const EdgeInsets.all(8),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Row(
                children: [
                  Expanded(
                    child: Tooltip(
                      message: l10n.switchDaemon,
                      child: SizedBox(
                        height: 32,
                        child: Button(
                          onPressed: () => showDaemonDialog(context, ride),
                          style: ButtonStyle(
                            backgroundColor: WidgetStateProperty.resolveWith(
                              (states) => ButtonThemeData.uncheckedInputColor(
                                theme,
                                states,
                                transparentWhenNone: true,
                                transparentWhenDisabled: true,
                              ),
                            ),
                            shape: const WidgetStatePropertyAll(
                              RoundedRectangleBorder(
                                borderRadius: BorderRadius.all(
                                  Radius.circular(9),
                                ),
                              ),
                            ),
                            elevation: const WidgetStatePropertyAll(0),
                            padding: const WidgetStatePropertyAll(
                              EdgeInsets.symmetric(horizontal: 10, vertical: 8),
                            ),
                          ),
                          child: Row(
                            children: [
                              const Icon(FluentIcons.pc1, size: 16),
                              const SizedBox(width: 10),
                              Expanded(
                                child: Text(
                                  ride.url,
                                  overflow: TextOverflow.ellipsis,
                                  textAlign: TextAlign.center,
                                  style: const TextStyle(
                                    fontSize: 13.5,
                                    height: 1,
                                  ),
                                ),
                              ),
                            ],
                          ),
                        ),
                      ),
                    ),
                  ),
                  const SizedBox(width: 4),
                  Tooltip(
                    message: l10n.settingsTitle,
                    child: SizedBox(
                      width: 32,
                      height: 32,
                      child: IconButton(
                        key: const ValueKey('settings:button'),
                        icon: const Icon(FluentIcons.settings, size: 16),
                        onPressed: () {
                          ride.hideDrawer();
                          context.go('/settings');
                        },
                        style: ButtonStyle(
                          padding: const WidgetStatePropertyAll(
                            EdgeInsets.zero,
                          ),
                          shape: const WidgetStatePropertyAll(
                            RoundedRectangleBorder(
                              borderRadius: BorderRadius.all(
                                Radius.circular(9),
                              ),
                            ),
                          ),
                          backgroundColor: WidgetStateProperty.resolveWith((
                            states,
                          ) {
                            if (settingsShown) {
                              // Matches a selected ListTile: the subtle fill
                              // it paints while hovered.
                              return ButtonThemeData.uncheckedInputColor(
                                theme,
                                {...states, WidgetState.hovered},
                                transparentWhenNone: true,
                                transparentWhenDisabled: true,
                              );
                            }
                            return ButtonThemeData.uncheckedInputColor(
                              theme,
                              states,
                              transparentWhenNone: true,
                            );
                          }),
                          foregroundColor: WidgetStatePropertyAll(
                            settingsShown
                                ? theme.resources.textFillColorPrimary
                                : theme.resources.textFillColorSecondary,
                          ),
                        ),
                      ),
                    ),
                  ),
                ],
              ),
            ],
          ),
        ),
      ],
    );
  }
}
