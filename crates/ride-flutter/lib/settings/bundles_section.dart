import 'dart:async';

import 'package:fluent_ui/fluent_ui.dart';

import '../app_state.dart';
import '../errors.dart';
import '../forms/form_page.dart';
import '../l10n/l10n.dart';
import '../theme.dart';
import '../ui/disclosure.dart';
import 'bundle_dialogs.dart';


/// The settings page's bundle block: what is installed, what runs, and one
/// control per thing a person can do about it.
///
/// It is its own section rather than a settings tab because a bundle's state
/// is live — the daemon pushes it — and the config form's Save has nothing to
/// do with it: every action here takes effect at once.
class BundlesSection extends StatefulWidget {
  const BundlesSection({super.key, required this.ride});

  final Ride ride;

  @override
  State<BundlesSection> createState() => _BundlesSectionState();
}

class _BundlesSectionState extends State<BundlesSection> {
  /// The cards a reader opened, by bundle name.
  final Set<String> _expanded = {};

  /// The bundles with a request in flight, so a second click cannot queue.
  final Set<String> _busy = {};

  String? _error;
  String? _notice;
  String? _buildLine;

  /// Whether a zip is being uploaded and installed; the picker is disabled
  /// while it is, so one file is never sent twice.
  bool _installing = false;

  Ride get ride => widget.ride;

  @override
  void initState() {
    super.initState();
    if (!ride.bundlesReady) unawaited(_refresh());
    unawaited(_loadVersion());
  }

  Future<void> _loadVersion() async {
    try {
      final info = await ride.send(const {'type': 'bundle_version'});
      final line = _formatBuildLine(info);
      if (mounted && line != null) setState(() => _buildLine = line);
    } catch (_) {
      // Optional build provenance banner; ignore if daemon or test stub omits it.
    }
  }

  Future<void> _refresh() async {
    try {
      await ride.refreshBundles();
      await _loadVersion();
    } catch (error) {
      if (mounted) setState(() => _error = errorText(context, error));
    }
  }

  /// One bundle's request, with the spinner and the banner it deserves.
  Future<void> _perform(
    String name,
    Future<void> Function() action,
    String Function() notice,
  ) async {
    setState(() {
      _busy.add(name);
      _error = null;
      _notice = null;
    });
    try {
      await action();
      if (mounted) setState(() => _notice = notice());
    } catch (error) {
      if (mounted) setState(() => _error = errorText(context, error));
    } finally {
      if (mounted) setState(() => _busy.remove(name));
    }
  }

  Future<void> _toggle(Map<String, dynamic> bundle, bool enabled) async {
    final l10n = context.l10n;
    final name = '${bundle['name'] ?? ''}';
    if (!enabled && bundle['essential'] == true) {
      if (!await confirmDisableCoreBundle(context, name) || !mounted) return;
    }
    final pending = _names(bundle['pending']);
    if (enabled && pending.isNotEmpty) {
      await _approve(bundle);
      return;
    }
    await _perform(
      name,
      () => ride.setBundleEnabled(name, enabled: enabled),
      () => enabled
          ? l10n.bundleEnabledNotice(name)
          : l10n.bundleDisabledNotice(name),
    );
  }

  Future<void> _approve(Map<String, dynamic> bundle) async {
    final name = '${bundle['name'] ?? ''}';
    final pending = _names(bundle['pending']);
    final approve = await showBundleApprovalDialog(
      context,
      name: name,
      version: '${bundle['version'] ?? ''}',
      pending: pending,
    );
    if (approve == null || !mounted) return;
    await _perform(
      name,
      () => ride.setBundleEnabled(name, enabled: true, approve: approve),
      () => context.l10n.bundleEnabledNotice(name),
    );
  }

  Future<void> _remove(Map<String, dynamic> bundle) async {
    final name = '${bundle['name'] ?? ''}';
    final answer = await showBundleRemoveDialog(
      context,
      name: name,
      core: bundle['essential'] == true,
    );
    if (!answer.confirmed || !mounted) return;
    await _perform(
      name,
      () => ride.removeBundle(name, purge: answer.purge),
      () => context.l10n.bundleRemovedNotice(name),
    );
  }

  Future<void> _upgrade(Map<String, dynamic> bundle) async {
    final name = '${bundle['name'] ?? ''}';
    var upToDate = false;
    await _perform(
      name,
      () async {
        final outcome = await upgradeCodeBundleFlow(context, ride, name);
        upToDate = outcome.upToDate;
      },
      () => upToDate
          ? context.l10n.bundleAlreadyUpToDate(name)
          : context.l10n.bundleUpgradedNotice(name),
    );
  }

  Future<void> _install() async {
    if (_installing) return;
    setState(() {
      _installing = true;
      _error = null;
      _notice = null;
    });
    try {
      final outcome = await installCodeBundleFlow(context, ride);
      if (!mounted || outcome == null) return;
      final l10n = context.l10n;
      setState(() => _notice = outcome.running
          ? l10n.bundleEnabledNotice(outcome.name)
          : l10n.bundleInstalledNotice(outcome.name));
    } catch (error) {
      if (mounted) setState(() => _error = errorText(context, error));
    } finally {
      if (mounted) setState(() => _installing = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        FormHeader(
          title: l10n.bundlesTitle,
          description: l10n.bundlesDescription,
          actions: [
            OutlinedButton(
              onPressed: _installing ? null : _install,
              child: Text(l10n.bundlesInstall),
            ),
            if (_installing)
              const SizedBox(
                width: 16,
                height: 16,
                child: ProgressRing(strokeWidth: 2),
              )
            else
              Tooltip(
                message: l10n.bundlesRefresh,
                child: IconButton(
                  icon: const Icon(FluentIcons.refresh),
                  onPressed: _refresh,
                ),
              ),
          ],
        ),
        const SizedBox(height: 16),
        if (_error != null) ...[
          FormBanner(message: _error!),
          const SizedBox(height: 12),
        ],
        if (_notice != null) ...[
          FormBanner(message: _notice!, kind: FormBannerKind.ok),
          const SizedBox(height: 12),
        ],
        if (!ride.bundlesReady)
          _BundleEmpty(text: l10n.bundlesLoading)
        else if (ride.bundles.isEmpty)
          _BundleEmpty(
            text: l10n.bundlesEmpty,
            action: OutlinedButton(
              onPressed: _installing ? null : _install,
              child: Text(l10n.bundlesInstall),
            ),
          )
        else
          Column(
            children: [
              for (var i = 0; i < ride.bundles.length; i++) ...[
                if (i > 0) const SizedBox(height: 12),
                _card(ride.bundles[i]),
              ],
            ],
          ),
        if (_buildLine != null) ...[
          const SizedBox(height: 16),
          Text(
            _buildLine!,
            style: TextStyle(
              fontSize: 11.5,
              fontFamily: 'Consolas',
              color: FluentTheme.of(context).resources.textFillColorSecondary,
            ),
          ),
        ],
      ],
    );
  }

  Widget _card(Map<String, dynamic> bundle) {
    final l10n = context.l10n;
    final theme = FluentTheme.of(context);
    final name = '${bundle['name'] ?? ''}';
    final version = '${bundle['version'] ?? ''}';
    final enabled = bundle['enabled'] == true;
    final failed = bundle['last_error'] != null;
    final pending = _names(bundle['pending']);
    final busy = _busy.contains(name);
    final (status, tone) = switch ((failed, pending.isNotEmpty, enabled)) {
      (true, _, _) => (l10n.bundleErrorState, theme.resources.systemFillColorCritical),
      (_, true, _) => (l10n.bundleApprovalNeeded, theme.accentColor.defaultBrushFor(theme.brightness)),
      (_, _, true) => (l10n.bundleRunning, Colors.green),
      _ => (l10n.bundleDisabled, theme.resources.textFillColorSecondary),
    };
    final open = _expanded.contains(name);
    return Card(
      key: ValueKey('bundle:$name'),
      margin: EdgeInsets.zero,
      padding: EdgeInsets.zero,
      borderRadius: BorderRadius.circular(14),
      child: Disclosure(
        open: open,
        onToggle: () => setState(() {
          if (!_expanded.remove(name)) _expanded.add(name);
        }),
        chevron: ChevronSide.trailing,
        headerPadding: const EdgeInsets.symmetric(horizontal: 16, vertical: 12),
        bodyPadding: EdgeInsets.zero,
        header: [
          Expanded(
            child: Row(
              children: [
                Flexible(
                  child: Text(
                    name,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: const TextStyle(
                      fontSize: 14.5,
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                ),
                const SizedBox(width: 8),
                Text(
                  'v$version',
                  style: TextStyle(
                    fontSize: 12,
                    fontFamily: 'Consolas',
                    color: theme.resources.textFillColorSecondary,
                  ),
                ),
                const SizedBox(width: 10),
                Container(
                  padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 2),
                  decoration: BoxDecoration(
                    color: tone.withValues(alpha: 0.12),
                    borderRadius: BorderRadius.circular(20),
                  ),
                  child: Text(
                    status,
                    style: TextStyle(fontSize: 11, color: tone),
                  ),
                ),
              ],
            ),
          ),
          if (busy)
            const Padding(
              padding: EdgeInsets.symmetric(horizontal: 12),
              child: SizedBox(
                width: 16,
                height: 16,
                child: ProgressRing(strokeWidth: 2),
              ),
            )
          else ...[
            if (pending.isEmpty)
              ToggleSwitch(
                checked: enabled,
                onChanged: (value) => _toggle(bundle, value),
              )
            else
              OutlinedButton(
                onPressed: () => _approve(bundle),
                child: Text(l10n.bundleApprove),
              ),
            if (bundle['source'] is Map &&
                (bundle['source'] as Map)['kind'] == 'remote') ...[
              const SizedBox(width: 4),
              Tooltip(
                message: l10n.bundleUpgrade,
                child: IconButton(
                  icon: const Icon(FluentIcons.update_restore),
                  onPressed: () => _upgrade(bundle),
                ),
              ),
            ],
            const SizedBox(width: 8),
            IconButton(
              icon: const Icon(FluentIcons.delete),
              onPressed: () => _remove(bundle),
            ),
          ],
        ],
        body: _details(bundle),
      ),
    );
  }

  Widget _details(Map<String, dynamic> bundle) {
    final l10n = context.l10n;
    final theme = FluentTheme.of(context);
    final muted = TextStyle(
      fontSize: 12.5,
      color: theme.resources.textFillColorSecondary,
    );
    final failed = bundle['last_error'];
    final pending = _names(bundle['pending']);
    final approved = _names(bundle['approved']);
    final modules = _names(bundle['modules']);
    final installedAt = '${bundle['installed_at'] ?? ''}';
    final source = _sourceText(l10n, bundle['source']);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        lineDivider,
        Padding(
          padding: const EdgeInsets.fromLTRB(16, 14, 16, 14),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              if (failed != null) ...[
                FormBanner(message: '$failed'),
                const SizedBox(height: 12),
              ],
              if (pending.isNotEmpty) ...[
                _label(l10n.bundlePendingPermissions),
                for (final permission in pending) _permission(permission),
                const SizedBox(height: 8),
                Align(
                  alignment: Alignment.centerRight,
                  child: FilledButton(
                    onPressed: () => _approve(bundle),
                    child: Text(l10n.bundleApproveAndEnable),
                  ),
                ),
                const SizedBox(height: 14),
              ],
              _label(l10n.bundleModules),
              if (modules.isEmpty)
                Text('—', style: muted)
              else
                for (final module in modules)
                  Text(
                    module,
                    style: TextStyle(
                      fontSize: 12.5,
                      fontFamily: 'Consolas',
                      color: theme.resources.textFillColorPrimary,
                    ),
                  ),
              const SizedBox(height: 12),
              _label(l10n.bundlePermissions),
              if (approved.isEmpty)
                Text(l10n.bundleNoPermissions, style: muted)
              else
                for (final permission in approved) _permission(permission),
              const SizedBox(height: 12),
              if (installedAt.isNotEmpty) Text(l10n.bundleInstalledAt(installedAt), style: muted),
              if (source != null) Text(l10n.bundleSource(source), style: muted),
            ],
          ),
        ),
      ],
    );
  }

  Widget _label(String text) {
    final theme = FluentTheme.of(context);
    return Padding(
      padding: const EdgeInsets.only(bottom: 4),
      child: Text(
        text,
        style: TextStyle(
          fontSize: 11,
          letterSpacing: 0.7,
          color: theme.resources.textFillColorSecondary,
        ),
      ),
    );
  }

  Widget _permission(String permission) {
    final theme = FluentTheme.of(context);
    return Padding(
      padding: const EdgeInsets.only(bottom: 4),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          SizedBox(
            width: 96,
            child: Text(
              permission,
              style: const TextStyle(fontSize: 12.5, fontFamily: 'Consolas'),
            ),
          ),
          Expanded(
            child: Text(
              bundlePermissionText(context.l10n, permission),
              style: TextStyle(
                fontSize: 12.5,
                color: theme.resources.textFillColorSecondary,
              ),
            ),
          ),
        ],
      ),
    );
  }

  static List<String> _names(dynamic raw) {
    if (raw is! List) return const [];
    return raw.whereType<String>().toList();
  }

  static String? _formatBuildLine(Map<String, dynamic> info) {
    final clientRaw = info['client'];
    if (clientRaw is! Map) return null;
    final client = clientRaw.cast<String, dynamic>();
    final ver = '${client['version'] ?? ''}'.trim();
    if (ver.isEmpty) return null;
    final sha = '${client['git_sha'] ?? ''}'.trim();
    final time = '${client['build_time'] ?? ''}'.trim();
    final buf = StringBuffer('Ride $ver');
    if (sha.isNotEmpty || time.isNotEmpty) {
      final parts = [
        if (sha.isNotEmpty) sha,
        if (time.isNotEmpty) time,
      ].join(' · ');
      buf.write(' ($parts)');
    }
    final daemonRaw = info['daemon'];
    if (daemonRaw is Map) {
      final daemon = daemonRaw.cast<String, dynamic>();
      final dSha = '${daemon['git_sha'] ?? ''}'.trim();
      final dVer = '${daemon['version'] ?? ''}'.trim();
      if (dVer.isNotEmpty &&
          (dVer != ver || (dSha.isNotEmpty && dSha != sha))) {
        buf.write(' · daemon $dVer ($dSha)');
      }
    }
    return buf.toString();
  }

  static String? _sourceText(AppLocalizations l10n, dynamic source) {
    if (source is! Map) return null;
    return switch ('${source['kind']}') {
      'binary' => l10n.bundleSourceBinary,
      'path' => '${source['path']}',
      'url' => '${source['url']}',
      'remote' => source['tag'] != null && '${source['tag']}'.isNotEmpty
          ? '${source['spec']} (${source['tag']})'
          : '${source['spec'] ?? source['url'] ?? ''}',
      _ => null,
    };
  }
}

/// The one line a section shows while it has nothing to list.
class _BundleEmpty extends StatelessWidget {
  const _BundleEmpty({required this.text, this.action});

  final String text;
  final Widget? action;

  @override
  Widget build(BuildContext context) {
    final theme = FluentTheme.of(context);
    return Card(
      margin: EdgeInsets.zero,
      padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 20),
      borderRadius: BorderRadius.circular(14),
      child: Row(
        children: [
          Expanded(
            child: Text(
              text,
              style: TextStyle(
                fontSize: 13,
                color: theme.resources.textFillColorSecondary,
              ),
            ),
          ),
          ?action,
        ],
      ),
    );
  }
}
