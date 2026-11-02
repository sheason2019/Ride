import 'dart:io';

import 'package:file_selector/file_selector.dart';
import 'package:fluent_ui/fluent_ui.dart';

import '../app_state.dart';
import '../errors.dart';
import '../l10n/l10n.dart';
import 'icon_action.dart';

const _bundleType = XTypeGroup(label: 'Ride bundle', extensions: ['zip']);

/// A page header's export action: writes the item to a client-chosen path.
Widget exportBundleButton({
  required String tooltip,
  required VoidCallback onPressed,
}) {
  return IconAction(
    tooltip: tooltip,
    icon: FluentIcons.upload,
    onPressed: onPressed,
  );
}

String bundleFileName(String name) {
  final clean = name.trim().replaceAll(RegExp(r'[/\\:*?"<>|]'), '-');
  return '${clean.isEmpty ? 'Ride' : clean}.ride.zip';
}

Future<String?> saveBundlePath(BuildContext context, String name) async {
  try {
    final location = await getSaveLocation(
      suggestedName: bundleFileName(name),
      acceptedTypeGroups: const [_bundleType],
    );
    return location?.path;
  } catch (error) {
    if (context.mounted) await showFailureDialog(context, error);
    return null;
  }
}

Future<String?> openBundlePath(BuildContext context) async {
  try {
    final file = await openFile(acceptedTypeGroups: const [_bundleType]);
    return file?.path;
  } catch (error) {
    if (context.mounted) await showFailureDialog(context, error);
    return null;
  }
}

Future<void> exportStoryBundle(
  BuildContext context,
  Ride ride,
  String id,
  String name,
) async {
  final path = await saveBundlePath(context, name);
  if (path == null || !context.mounted) return;
  try {
    final bytes = await ride.exportStory(id);
    await File(path).writeAsBytes(bytes, flush: true);
    if (!context.mounted) return;
    await _showExportNotice(context, path);
  } catch (error) {
    if (context.mounted) await showFailureDialog(context, error);
  }
}

Future<void> exportAgentBundle(
  BuildContext context,
  Ride ride,
  String id,
  String name,
) async {
  final path = await saveBundlePath(context, name);
  if (path == null || !context.mounted) return;
  try {
    final bytes = await ride.exportAgent(id);
    await File(path).writeAsBytes(bytes, flush: true);
    if (!context.mounted) return;
    await _showExportNotice(context, path);
  } catch (error) {
    if (context.mounted) await showFailureDialog(context, error);
  }
}

/// Fluent's transient popup: an info bar that fades away on its own.
Future<void> _showExportNotice(BuildContext context, String path) {
  final l10n = context.l10n;
  return displayInfoBar(
    context,
    builder: (context, close) => ConstrainedBox(
      constraints: const BoxConstraints(maxWidth: 460),
      child: InfoBar(
        title: Text(l10n.exportDone),
        content: Text(l10n.bundleSavedTo(path)),
        severity: InfoBarSeverity.success,
        onClose: close,
      ),
    ),
  );
}

Future<void> importBundle(BuildContext context, Ride ride) async {
  final path = await openBundlePath(context);
  if (path == null || !context.mounted) return;
  try {
    final summary = await ride.importBundle(await File(path).readAsBytes());
    if (!context.mounted) return;
    final l10n = context.l10n;
    final media = (summary['media_files'] as num?)?.toInt() ?? 0;
    final story = summary['story'] as Map?;
    final agent = summary['agent'] as Map?;
    final warnings = ((summary['warnings'] as List?) ?? const [])
        .whereType<String>()
        .join('\n');
    final body = StringBuffer();
    if (story != null) {
      body.writeln(
        l10n.importedStory(
          '${story['name'] ?? ''}',
          (story['saves'] as num?)?.toInt() ?? 0,
          media,
        ),
      );
    } else if (agent != null) {
      body.writeln(
        l10n.importedAgent(
          '${agent['name'] ?? ''}',
          (agent['agents'] as num?)?.toInt() ?? 0,
          media,
        ),
      );
    }
    if (warnings.isNotEmpty) {
      body.writeln(l10n.bundleWarnings(warnings));
    }
    await showBundleDialog(
      context,
      title: l10n.importDone,
      body: body.toString().trim(),
    );
  } catch (error) {
    if (context.mounted) await showFailureDialog(context, error);
  }
}

Future<void> showBundleDialog(
  BuildContext context, {
  required String title,
  required String body,
}) {
  return showDialog<void>(
    context: context,
    barrierDismissible: true,
    builder: (context) => ContentDialog(
      title: Text(title),
      constraints: const BoxConstraints(maxWidth: 560, maxHeight: 520),
      content: body.isEmpty
          ? null
          : SingleChildScrollView(
              child: SelectableText(
                body,
                style: const TextStyle(fontSize: 13, height: 1.5),
              ),
            ),
      actions: [
        Button(
          onPressed: () => Navigator.pop(context),
          child: Text(context.l10n.close),
        ),
      ],
    ),
  );
}
