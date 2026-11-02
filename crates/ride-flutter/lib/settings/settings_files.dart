import 'dart:io';

import 'package:file_selector/file_selector.dart';
import 'package:fluent_ui/fluent_ui.dart';

import '../app_state.dart';
import '../errors.dart';
import '../l10n/l10n.dart';
import '../ui/confirm.dart';
import '../ui/icon_action.dart';

const _settingsType = XTypeGroup(label: 'Ride settings', extensions: ['json']);

const _settingsFileName = 'Ride.settings.json';

/// A header button for the Settings page, styled like the bundle actions.
Widget settingsAction({
  required String tooltip,
  required IconData icon,
  required VoidCallback? onPressed,
}) {
  return IconAction(tooltip: tooltip, icon: icon, onPressed: onPressed);
}

/// Writes the daemon's settings to a client-chosen path, after the user
/// confirms the file will hold secrets.
Future<void> exportSettings(BuildContext context, Ride ride) async {
  final l10n = context.l10n;
  final confirmed = await confirmAction(
    context,
    title: l10n.settingsExport,
    body: l10n.settingsSensitiveWarning,
    action: l10n.settingsExport,
  );
  if (!confirmed || !context.mounted) return;
  String? path;
  try {
    path = (await getSaveLocation(
      suggestedName: _settingsFileName,
      acceptedTypeGroups: const [_settingsType],
    ))?.path;
  } catch (error) {
    if (context.mounted) await showFailureDialog(context, error);
    return;
  }
  if (path == null || !context.mounted) return;
  try {
    final reply = await ride.send({'type': 'export_settings'});
    final text = '${reply['settings'] ?? ''}';
    if (text.isEmpty) {
      throw Exception('the daemon did not answer');
    }
    await File(path).writeAsString(text);
    if (!context.mounted) return;
    await _notice(context, l10n.exportDone, l10n.bundleSavedTo(path));
  } catch (error) {
    if (context.mounted) await showFailureDialog(context, error);
  }
}

/// Reads a client-chosen settings file into the connected daemon. Returns
/// whether the daemon took it, so the page can reload its drafts.
Future<bool> importSettings(BuildContext context, Ride ride) async {
  final l10n = context.l10n;
  final XFile? file;
  try {
    file = await openFile(acceptedTypeGroups: const [_settingsType]);
  } catch (error) {
    if (context.mounted) await showFailureDialog(context, error);
    return false;
  }
  final path = file?.path;
  if (path == null || !context.mounted) return false;
  final String raw;
  try {
    raw = await File(path).readAsString();
  } catch (error) {
    if (context.mounted) await showFailureDialog(context, error);
    return false;
  }
  if (!context.mounted) return false;
  final confirmed = await confirmAction(
    context,
    title: l10n.settingsImport,
    body: l10n.settingsImportConfirm,
    action: l10n.settingsImport,
  );
  if (!confirmed || !context.mounted) return false;
  try {
    await ride.send({'type': 'import_settings', 'text': raw});
    if (!context.mounted) return false;
    await _notice(context, l10n.importDone, null);
    return true;
  } catch (error) {
    if (context.mounted) await showFailureDialog(context, error);
    return false;
  }
}

/// Fluent's transient popup: an info bar that fades away on its own.
Future<void> _notice(BuildContext context, String title, String? body) {
  return displayInfoBar(
    context,
    builder: (context, close) => ConstrainedBox(
      constraints: const BoxConstraints(maxWidth: 460),
      child: InfoBar(
        title: Text(title),
        content: body == null ? null : Text(body),
        severity: InfoBarSeverity.success,
        onClose: close,
      ),
    ),
  );
}
