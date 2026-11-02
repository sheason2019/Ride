import 'dart:async';

import 'package:fluent_ui/fluent_ui.dart';

import '../app_state.dart';
import '../errors.dart';
import '../l10n/l10n.dart';
import '../src/rust/api.dart' show Failure;

Future<void> showDaemonDialog(BuildContext context, Ride ride) {
  return showDialog<void>(
    context: context,
    barrierDismissible: true,
    builder: (context) => _DaemonDialog(ride: ride),
  );
}

/// Switches daemons: this device, the daemons already connected to, or a new
/// URL and secret. A failed switch keeps the dialog open with the reason.
class _DaemonDialog extends StatefulWidget {
  const _DaemonDialog({required this.ride});

  final Ride ride;

  @override
  State<_DaemonDialog> createState() => _DaemonDialogState();
}

class _DaemonDialogState extends State<_DaemonDialog> {
  late final _url = TextEditingController(text: widget.ride.remoteUrl);
  final _secret = TextEditingController();
  bool _adding = false;
  bool _busy = false;
  String? _connecting;
  Failure? _failure;

  @override
  void dispose() {
    _url.dispose();
    _secret.dispose();
    super.dispose();
  }

  Future<void> _switchTo(String url) async {
    if (_busy) return;
    setState(() {
      _busy = true;
      _connecting = url;
      _failure = null;
    });
    final failure = await widget.ride.switchTo(url, null);
    if (!mounted) return;
    if (failure == null) {
      Navigator.pop(context);
      return;
    }
    setState(() {
      _busy = false;
      _connecting = null;
      _failure = failure;
      _url.text = url;
      _secret.clear();
      _adding = true;
    });
  }

  Future<void> _connect() async {
    if (_busy) return;
    setState(() {
      _busy = true;
      _failure = null;
    });
    final failure = await widget.ride.switchTo(_url.text, _secret.text);
    if (!mounted) return;
    if (failure == null) {
      Navigator.pop(context);
      return;
    }
    setState(() {
      _busy = false;
      _failure = failure;
    });
  }

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final theme = FluentTheme.of(context);
    return PopScope(
      canPop: !_busy,
      child: ContentDialog(
        title: Text(l10n.connectDaemonTitle),
        constraints: const BoxConstraints(maxWidth: 460, maxHeight: 520),
        content: SizedBox(
          width: 420,
          child: _adding ? _form(context, l10n, theme) : _list(context, l10n),
        ),
        actions: _actions(context, l10n),
      ),
    );
  }

  List<Widget> _actions(BuildContext context, AppLocalizations l10n) {
    if (!_adding) {
      return [
        Button(
          onPressed: _busy ? null : () => Navigator.pop(context),
          child: Text(l10n.cancel),
        ),
      ];
    }
    return [
      Button(
        onPressed: _busy ? null : () => setState(() => _adding = false),
        child: Text(l10n.back),
      ),
      FilledButton(
        onPressed: _busy ? null : _connect,
        child: Stack(
          alignment: Alignment.center,
          children: [
            Opacity(opacity: _busy ? 0 : 1, child: Text(l10n.connect)),
            if (_busy)
              const SizedBox(
                width: 14,
                height: 14,
                child: ProgressRing(strokeWidth: 2),
              ),
          ],
        ),
      ),
    ];
  }

  Widget _list(BuildContext context, AppLocalizations l10n) {
    final local = widget.ride.remoteUrl.isEmpty;
    return SingleChildScrollView(
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          _tile(
            icon: FluentIcons.pc1,
            loading: _busy && _connecting == '',
            title: l10n.daemonLocal,
            subtitle: l10n.daemonUrlLocalHint,
            current: local,
            onPressed: _busy ? null : () => _switchTo(''),
          ),
          for (final daemon in widget.ride.daemons)
            _tile(
              icon: FluentIcons.globe,
              loading: _busy && _connecting == daemon.url,
              title: daemon.url,
              subtitle: daemon.token == null ? null : l10n.daemonTokenSaved,
              current: daemon.url == widget.ride.remoteUrl,
              onPressed: _busy ? null : () => _switchTo(daemon.url),
              trailing: daemon.url == widget.ride.remoteUrl
                  ? null
                  : IconButton(
                      icon: const Icon(FluentIcons.delete, size: 12),
                      onPressed: _busy
                          ? null
                          : () {
                              final failure = widget.ride.removeDaemon(
                                daemon.url,
                              );
                              setState(() {});
                              unawaited(reportFailure(context, failure));
                            },
                    ),
            ),
          _tile(
            icon: FluentIcons.add,
            title: l10n.daemonNewConnection,
            onPressed: _busy
                ? null
                : () => setState(() {
                    _adding = true;
                    _failure = null;
                  }),
          ),
        ],
      ),
    );
  }

  Widget _tile({
    required IconData icon,
    bool loading = false,
    required String title,
    String? subtitle,
    bool current = false,
    VoidCallback? onPressed,
    Widget? trailing,
  }) {
    return ListTile.selectable(
      selected: current,
      onPressed: onPressed,
      leading: loading
          ? const SizedBox(
              width: 16,
              height: 16,
              child: ProgressRing(strokeWidth: 2),
            )
          : Icon(icon, size: 16),
      title: Text(title, style: const TextStyle(fontSize: 13.5)),
      subtitle: subtitle == null
          ? null
          : Text(subtitle, style: const TextStyle(fontSize: 11.5)),
      trailing: trailing,
      margin: const EdgeInsets.symmetric(vertical: 2),
    );
  }

  Widget _form(
    BuildContext context,
    AppLocalizations l10n,
    FluentThemeData theme,
  ) {
    return Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        InfoLabel(
          label: 'URL',
          child: TextBox(
            controller: _url,
            placeholder: 'https://ride.example.com',
            enabled: !_busy,
          ),
        ),
        const SizedBox(height: 6),
        Text(
          l10n.daemonUrlLocalHint,
          style: TextStyle(
            fontSize: 11.5,
            color: theme.resources.textFillColorSecondary,
          ),
        ),
        const SizedBox(height: 12),
        InfoLabel(
          label: l10n.daemonSecretHint,
          child: TextBox(
            controller: _secret,
            obscureText: true,
            enabled: !_busy,
            onSubmitted: (_) => _connect(),
          ),
        ),
        if (_failure != null) ...[
          const SizedBox(height: 12),
          Text(
            failureSummary(context, _failure!),
            style: TextStyle(
              fontSize: 12.5,
              color: theme.resources.systemFillColorCritical,
            ),
          ),
        ],
      ],
    );
  }
}
