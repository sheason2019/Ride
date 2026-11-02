import 'package:fluent_ui/fluent_ui.dart';

import '../l10n/l10n.dart';

/// The dot in the header that says whether the copy stands where the
/// daemon's version left it, and whether the stream saying so is open.
class SyncIndicator extends StatelessWidget {
  const SyncIndicator({super.key, this.state});

  final ({bool synced, String version, bool online})? state;

  @override
  Widget build(BuildContext context) {
    final theme = FluentTheme.of(context);
    final state = this.state;
    final online = state?.online ?? false;
    final synced = state?.synced ?? false;
    final label = state == null
        ? context.l10n.connectingToDaemon
        : !online
        ? context.l10n.daemonOffline
        : synced
        ? context.l10n.inSyncWithDaemon
        : context.l10n.catchingUp;
    return Tooltip(
      message: online && state!.version.isNotEmpty
          ? '$label\n${state.version}'
          : label,
      child: Container(
        width: 7,
        height: 7,
        decoration: BoxDecoration(
          shape: BoxShape.circle,
          color: state == null
              ? theme.resources.textFillColorSecondary
              : !online
              ? theme.resources.systemFillColorCritical
              : synced
              ? theme.accentColor.defaultBrushFor(theme.brightness)
              : theme.resources.textFillColorSecondary,
        ),
      ),
    );
  }
}
