import 'dart:io';

import 'package:fluent_ui/fluent_ui.dart';

import '../app_state.dart';
import '../dialogs/daemon_dialog.dart';
import '../errors.dart';
import '../forms/form_page.dart';
import '../l10n/l10n.dart';
import '../settings/bundle_dialogs.dart';
import '../ui/bundle_files.dart' show openBundlePath;

/// First-run onboarding when this lightweight shell boots with no engine bundle
/// installed yet.
class EngineBootstrapScreen extends StatefulWidget {
  const EngineBootstrapScreen({super.key, required this.ride});

  final Ride ride;

  @override
  State<EngineBootstrapScreen> createState() => _EngineBootstrapScreenState();
}

class _EngineBootstrapScreenState extends State<EngineBootstrapScreen> {
  final _spec = TextEditingController();
  bool _busy = false;
  String? _error;

  Ride get ride => widget.ride;

  @override
  void dispose() {
    _spec.dispose();
    super.dispose();
  }

  Future<void> _installUrl() async {
    final spec = _spec.text.trim();
    if (spec.isEmpty || _busy) return;
    await _run(() async {
      final report = await ride.installCodeBundleUrl(spec);
      if (mounted) await finishBundleInstallReport(context, ride, report);
    });
  }

  Future<void> _installLocal() async {
    if (_busy) return;
    final path = await openBundlePath(context);
    if (path == null || !mounted) return;
    await _run(() async {
      final report = await ride.installCodeBundle(await File(path).readAsBytes());
      if (mounted) await finishBundleInstallReport(context, ride, report);
    });
  }

  Future<void> _approvePending(Map<String, dynamic> bundle) async {
    final name = '${bundle['name'] ?? ''}';
    final version = '${bundle['version'] ?? ''}';
    final pending = ((bundle['pending'] as List?) ?? const [])
        .whereType<String>()
        .toList();
    if (pending.isEmpty || _busy) return;
    final approve = await showBundleApprovalDialog(
      context,
      name: name,
      version: version,
      pending: pending,
    );
    if (approve == null || !mounted) return;
    await _run(() => ride.setBundleEnabled(name, enabled: true, approve: approve));
  }

  Future<void> _run(Future<void> Function() task) async {
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      await task();
    } catch (error) {
      if (mounted) setState(() => _error = errorText(context, error));
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final theme = FluentTheme.of(context);
    final pendingBundle = ride.bundles.cast<Map<String, dynamic>?>().firstWhere(
          (b) =>
              b != null &&
              ((b['pending'] as List?) ?? const []).isNotEmpty,
          orElse: () => null,
        );
    return Center(
      child: SingleChildScrollView(
        padding: const EdgeInsets.all(24),
        child: Center(
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 560),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              mainAxisSize: MainAxisSize.min,
              children: [
                Text(
                  l10n.engineBootstrapTitle,
                  style: const TextStyle(
                    fontSize: 18,
                    fontWeight: FontWeight.w600,
                  ),
                ),
                const SizedBox(height: 8),
                Text(
                  l10n.engineBootstrapDescription,
                  style: TextStyle(
                    fontSize: 13,
                    color: theme.resources.textFillColorSecondary,
                  ),
                ),
                const SizedBox(height: 16),
                if (_error != null) ...[
                  FormBanner(message: _error!),
                  const SizedBox(height: 12),
                ],
                InfoLabel(
                  label: l10n.bundleInstallSpecLabel,
                  child: TextBox(
                    controller: _spec,
                    enabled: !_busy,
                    placeholder: l10n.bundleInstallSpecHint,
                    onSubmitted: (_) => _installUrl(),
                  ),
                ),
                const SizedBox(height: 14),
                Wrap(
                  spacing: 8,
                  runSpacing: 8,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  children: [
                    ValueListenableBuilder<TextEditingValue>(
                      valueListenable: _spec,
                      builder: (context, value, _) => FilledButton(
                        onPressed:
                            _busy || value.text.trim().isEmpty
                                ? null
                                : _installUrl,
                        child: Text(l10n.bundleInstallAction),
                      ),
                    ),
                    OutlinedButton(
                      onPressed: _busy ? null : _installLocal,
                      child: Text(l10n.bundleChooseLocalZip),
                    ),
                    Button(
                      onPressed:
                          _busy ? null : () => showDaemonDialog(context, ride),
                      child: Text(l10n.connectToDaemon),
                    ),
                    if (pendingBundle != null)
                      OutlinedButton(
                        onPressed:
                            _busy ? null : () => _approvePending(pendingBundle),
                        child: Text(
                          '${l10n.bundleApprove} (${pendingBundle['name']})',
                        ),
                      ),
                    if (_busy)
                      const SizedBox(
                        width: 18,
                        height: 18,
                        child: ProgressRing(strokeWidth: 2),
                      ),
                  ],
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}
