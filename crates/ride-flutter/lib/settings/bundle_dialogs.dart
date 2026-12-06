import 'dart:io';

import 'package:fluent_ui/fluent_ui.dart';

import '../app_state.dart';
import '../forms/form_page.dart';
import '../l10n/l10n.dart';
import '../ui/bundle_files.dart' show openBundlePath;

/// The sentence one dangerous permission gets, in the screen's language. The
/// names are the manifest's own spelling; the words say what a person is
/// handing over.
String bundlePermissionText(AppLocalizations l10n, String permission) {
  return switch (permission) {
    'host_fs' => l10n.bundlePermissionHostFs,
    'host_exec' => l10n.bundlePermissionHostExec,
    'host_env' => l10n.bundlePermissionHostEnv,
    'host_net' => l10n.bundlePermissionHostNet,
    _ => permission,
  };
}

/// What an install left behind: the bundle's name, and whether it ended up
/// running — the section's banner says which.
typedef InstallOutcome = ({String name, bool running});

/// Resolves an install or upgrade report: if dangerous permissions remain
/// pending, asks the user in one dialog and enables without re-uploading.
Future<InstallOutcome> finishBundleInstallReport(
  BuildContext context,
  Ride ride,
  Map<String, dynamic> report,
) async {
  final name = '${report['name'] ?? ''}';
  final pending = ((report['pending'] as List?) ?? const [])
      .whereType<String>()
      .toList();
  if (pending.isEmpty || !context.mounted) {
    return (name: name, running: report['enabled'] == true);
  }
  final approve = await showBundleApprovalDialog(
    context,
    name: name,
    version: '${report['version'] ?? ''}',
    pending: pending,
  );
  if (approve == null || !context.mounted) {
    return (name: name, running: false);
  }
  await ride.setBundleEnabled(name, enabled: true, approve: approve);
  return (name: name, running: true);
}

sealed class _InstallPick {}

final class _PickRemote extends _InstallPick {
  _PickRemote(this.spec);
  final String spec;
}

final class _PickLocal extends _InstallPick {}

class _InstallBundleDialog extends StatefulWidget {
  const _InstallBundleDialog();

  @override
  State<_InstallBundleDialog> createState() => _InstallBundleDialogState();
}

class _InstallBundleDialogState extends State<_InstallBundleDialog> {
  final _spec = TextEditingController();

  @override
  void dispose() {
    _spec.dispose();
    super.dispose();
  }

  void _submit() {
    final value = _spec.text.trim();
    if (value.isEmpty) return;
    Navigator.pop(context, _PickRemote(value));
  }

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    return ContentDialog(
      title: Text(l10n.bundleInstallDialogTitle),
      constraints: const BoxConstraints(maxWidth: 520),
      content: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        mainAxisSize: MainAxisSize.min,
        children: [
          InfoLabel(
            label: l10n.bundleInstallSpecLabel,
            child: TextBox(
              controller: _spec,
              autofocus: true,
              placeholder: l10n.bundleInstallSpecHint,
              onSubmitted: (_) => _submit(),
            ),
          ),
        ],
      ),
      actions: [
        Button(
          onPressed: () => Navigator.pop(context, _PickLocal()),
          child: Text(l10n.bundleChooseLocalZip),
        ),
        Button(
          onPressed: () => Navigator.pop(context),
          child: Text(l10n.bundleCancel),
        ),
        ValueListenableBuilder<TextEditingValue>(
          valueListenable: _spec,
          builder: (context, value, _) => FilledButton(
            onPressed: value.text.trim().isEmpty ? null : _submit,
            child: Text(l10n.bundleInstallAction),
          ),
        ),
      ],
    );
  }
}

/// Asks for a GitHub repo / URL or a local zip, installs it, and handles any
/// pending dangerous permission approval in one flow.
///
/// A failure is thrown to the caller, which keeps the one banner a section
/// has; a cancelled pick is `null`.
Future<InstallOutcome?> installCodeBundleFlow(
  BuildContext context,
  Ride ride,
) async {
  final pick = await showDialog<_InstallPick>(
    context: context,
    builder: (context) => const _InstallBundleDialog(),
  );
  if (pick == null || !context.mounted) return null;
  final Map<String, dynamic> report;
  switch (pick) {
    case _PickRemote(:final spec):
      report = await ride.installCodeBundleUrl(spec);
    case _PickLocal():
      final path = await openBundlePath(context);
      if (path == null || !context.mounted) return null;
      report = await ride.installCodeBundle(await File(path).readAsBytes());
  }
  if (!context.mounted) {
    return (name: '${report['name'] ?? ''}', running: report['enabled'] == true);
  }
  return finishBundleInstallReport(context, ride, report);
}

/// Upgrades a remote-sourced bundle and prompts if new permissions are added.
Future<({String name, bool running, bool upToDate})> upgradeCodeBundleFlow(
  BuildContext context,
  Ride ride,
  String name,
) async {
  final report = await ride.upgradeBundle(name);
  final warnings = ((report['warnings'] as List?) ?? const [])
      .whereType<String>()
      .toList();
  final upToDate = warnings.contains('already up to date');
  if (!context.mounted) {
    return (
      name: '${report['name'] ?? name}',
      running: report['enabled'] == true,
      upToDate: upToDate,
    );
  }
  final outcome = await finishBundleInstallReport(context, ride, report);
  return (name: outcome.name, running: outcome.running, upToDate: upToDate);
}

/// Every pending permission, always shown, never pre-decided: a dialog that
/// approves on a stray Enter is not a decision. Closing it refuses, and the
/// bundle stays installed and off.
Future<List<String>?> showBundleApprovalDialog(
  BuildContext context, {
  required String name,
  required String version,
  required List<String> pending,
}) {
  final l10n = context.l10n;
  final theme = FluentTheme.of(context);
  return showDialog<List<String>>(
    context: context,
    builder: (context) => ContentDialog(
      title: Text(l10n.bundleApprovalTitle(name)),
      constraints: const BoxConstraints(maxWidth: 560, maxHeight: 560),
      content: SingleChildScrollView(
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          mainAxisSize: MainAxisSize.min,
          children: [
            Text(l10n.bundleApprovalBody(name, version)),
            const SizedBox(height: 14),
            for (final permission in pending)
              Padding(
                padding: const EdgeInsets.only(bottom: 10),
                child: Row(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      permission,
                      style: const TextStyle(
                        fontSize: 12.5,
                        fontFamily: 'Consolas',
                      ),
                    ),
                    const SizedBox(width: 10),
                    Expanded(
                      child: Text(
                        bundlePermissionText(l10n, permission),
                        style: TextStyle(
                          fontSize: 12.5,
                          color: theme.resources.textFillColorSecondary,
                        ),
                      ),
                    ),
                  ],
                ),
              ),
            Text(
              l10n.bundleApprovalRefusal,
              style: TextStyle(
                fontSize: 12.5,
                color: theme.resources.textFillColorSecondary,
              ),
            ),
          ],
        ),
      ),
      actions: [
        Button(
          onPressed: () => Navigator.pop(context),
          child: Text(l10n.bundleCancel),
        ),
        FilledButton(
          onPressed: () => Navigator.pop(context, pending),
          child: Text(l10n.bundleApproveAndEnable),
        ),
      ],
    ),
  );
}

/// What removing a bundle takes with it: its code always, its `data/` only
/// when the checkbox says so.
Future<({bool confirmed, bool purge})> showBundleRemoveDialog(
  BuildContext context, {
  required String name,
  required bool core,
}) async {
  final l10n = context.l10n;
  var purge = false;
  final confirmed = await showDialog<bool>(
    context: context,
    builder: (context) => StatefulBuilder(
      builder: (context, setLocal) => ContentDialog(
        title: Text(l10n.bundleRemoveTitle(name)),
        constraints: const BoxConstraints(maxWidth: 560),
        content: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          mainAxisSize: MainAxisSize.min,
          children: [
            if (core) ...[
              FormBanner(message: l10n.bundleCoreWarning),
              const SizedBox(height: 12),
            ],
            Text(l10n.bundleRemoveBody),
            const SizedBox(height: 12),
            Checkbox(
              checked: purge,
              onChanged: (value) => setLocal(() => purge = value ?? false),
              content: Text(l10n.bundlePurgeData),
            ),
          ],
        ),
        actions: [
          Button(
            onPressed: () => Navigator.pop(context, false),
            child: Text(l10n.bundleCancel),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(context, true),
            child: Text(l10n.bundleRemove),
          ),
        ],
      ),
    ),
  );
  return (confirmed: confirmed == true, purge: purge);
}

/// Switching the engine off is not like switching any other bundle off: the
/// daemon keeps answering HTTP, but nothing serves the workspace.
Future<bool> confirmDisableCoreBundle(BuildContext context, String name) async {
  final l10n = context.l10n;
  final confirmed = await showDialog<bool>(
    context: context,
    builder: (context) => ContentDialog(
      title: Text(l10n.bundleDisableCoreTitle),
      constraints: const BoxConstraints(maxWidth: 560),
      content: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        mainAxisSize: MainAxisSize.min,
        children: [
          Text(l10n.bundleCoreWarning),
          const SizedBox(height: 12),
          Text(name, style: const TextStyle(fontFamily: 'Consolas', fontSize: 12.5)),
        ],
      ),
      actions: [
        Button(
          onPressed: () => Navigator.pop(context, false),
          child: Text(l10n.bundleCancel),
        ),
        FilledButton(
          onPressed: () => Navigator.pop(context, true),
          child: Text(l10n.bundleDisable),
        ),
      ],
    ),
  );
  return confirmed == true;
}
