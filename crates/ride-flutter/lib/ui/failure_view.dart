import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter/services.dart' show Clipboard, ClipboardData;

import '../l10n/l10n.dart';
import '../theme.dart';

/// The raw failure, selectable and copyable: a technical reader can take it
/// straight to a terminal or a bug report. Used by the dialog a command
/// failure opens and by the boot screen a daemon failure leaves.
class FailureDetailsView extends StatefulWidget {
  const FailureDetailsView({
    super.key,
    required this.details,
    this.daemonUrl,
    this.showHeading = true,
  });

  final String details;

  /// The daemon the failure came from, written into the copied report.
  final String? daemonUrl;

  /// Whether the block carries its own heading; a dialog whose title already
  /// says it does not.
  final bool showHeading;

  @override
  State<FailureDetailsView> createState() => _FailureDetailsViewState();
}

class _FailureDetailsViewState extends State<FailureDetailsView> {
  final _scroll = ScrollController();
  bool _copied = false;

  @override
  void didUpdateWidget(covariant FailureDetailsView oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.details != widget.details) {
      _copied = false;
      if (_scroll.hasClients) _scroll.jumpTo(0);
    }
  }

  @override
  void dispose() {
    _scroll.dispose();
    super.dispose();
  }

  Future<void> _copy() async {
    final url = widget.daemonUrl;
    final report = [
      if (url != null && url.isNotEmpty) 'Daemon: $url',
      widget.details,
    ].join('\n\n');
    await Clipboard.setData(ClipboardData(text: report));
    if (mounted) setState(() => _copied = true);
  }

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final theme = FluentTheme.of(context);
    final muted = theme.resources.textFillColorSecondary;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      mainAxisSize: MainAxisSize.min,
      children: [
        Row(
          children: [
            if (widget.showHeading)
              Expanded(
                child: Text(
                  l10n.errorDetails,
                  style: TextStyle(
                    fontSize: 12.5,
                    fontWeight: FontWeight.w600,
                    color: muted,
                  ),
                ),
              )
            else
              const Spacer(),
            SizedBox(
              height: 28,
              child: OutlinedButton(
                onPressed: _copy,
                child: Text(
                  _copied ? l10n.errorDetailsCopied : l10n.copyErrorDetails,
                  style: const TextStyle(fontSize: 12),
                ),
              ),
            ),
          ],
        ),
        const SizedBox(height: 6),
        Container(
          constraints: const BoxConstraints(maxHeight: 240),
          padding: const EdgeInsets.all(10),
          decoration: BoxDecoration(
            color: theme.resources.controlFillColorSecondary,
            borderRadius: BorderRadius.circular(5),
            border: Border.all(
              color: theme.resources.controlStrokeColorDefault,
            ),
          ),
          child: Scrollbar(
            controller: _scroll,
            child: SingleChildScrollView(
              controller: _scroll,
              child: SelectableText(
                widget.details,
                style: mono.copyWith(fontSize: 11.5, height: 1.5),
              ),
            ),
          ),
        ),
        const SizedBox(height: 6),
        Text(
          l10n.errorDetailsHint,
          style: TextStyle(fontSize: 11.5, color: muted),
        ),
      ],
    );
  }
}
