import 'package:fluent_ui/fluent_ui.dart';
import 'package:go_router/go_router.dart';

import '../app_state.dart';
import '../errors.dart';
import '../l10n/l10n.dart';
import '../ui/bundle_files.dart';
import '../ui/reference_images.dart';
import 'form_page.dart';

/// One ordinary agent's self, read-only: the public profile and the persona it
/// wrote. The agent's tools write these during the conversation; this page
/// never changes them.
class SelfPage extends StatefulWidget {
  const SelfPage({super.key, required this.ride, required this.agentId});

  final Ride ride;
  final String agentId;

  @override
  State<SelfPage> createState() => _SelfPageState();
}

class _SelfPageState extends State<SelfPage> {
  Map<String, dynamic>? _self;
  String? _error;
  bool _loaded = false;

  Ride get ride => widget.ride;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    try {
      final state = await ride.agentSelf(widget.agentId);
      if (!mounted) return;
      setState(() {
        _self = state;
        _loaded = true;
      });
    } catch (e) {
      if (!mounted) return;
      setState(() => _error = errorText(context, e));
    }
  }

  void _close() {
    if (context.canPop()) {
      context.pop();
    } else {
      context.go('/');
    }
  }

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final name = '${_self?['name'] ?? ''}'.trim();
    final title = name.isEmpty ? l10n.agentSelf : name;
    return FormPage(
      title: l10n.agentSelf,
      onBack: _close,
      actions: [
        exportBundleButton(
          tooltip: l10n.exportAgent,
          onPressed: () => exportAgentBundle(
            context,
            ride,
            widget.agentId,
            name.isEmpty ? widget.agentId : name,
          ),
        ),
      ],
      child: FormSection(
        title: title,
        description: l10n.agentSelfNote,
        error: _error,
        children: [
          if (!_loaded && _error == null)
            const Padding(
              padding: EdgeInsets.symmetric(vertical: 12),
              child: Center(
                child: SizedBox(
                  width: 18,
                  height: 18,
                  child: ProgressRing(strokeWidth: 2),
                ),
              ),
            )
          else if (_self != null) ...[
            _identity(context),
            FormEntry(
              label: l10n.persona,
              section: true,
              child: _persona(context),
            ),
          ],
        ],
      ),
    );
  }

  /// The agent's portrait and public profile, under its name.
  Widget _identity(BuildContext context) {
    final l10n = context.l10n;
    final description = '${_self?['description'] ?? ''}'.trim();
    return Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        MediaAvatar(
          ride: ride,
          owner: widget.agentId,
          url: '${_self?['avatar'] ?? ''}',
          size: 64,
        ),
        const SizedBox(width: 16),
        Expanded(
          child: description.isEmpty
              ? _muted(context, l10n.noProfile)
              : SelectableText(
                  description,
                  style: const TextStyle(fontSize: 13, height: 1.55),
                ),
        ),
      ],
    );
  }

  Widget _persona(BuildContext context) {
    final l10n = context.l10n;
    final persona = (_self?['persona'] as Map?)?.cast<String, dynamic>();
    final text = '${persona?['text'] ?? ''}'.trim();
    if (text.isEmpty) return _muted(context, l10n.noPersona);
    return SelectableText(
      text,
      style: const TextStyle(fontSize: 13, height: 1.55),
    );
  }

  Widget _muted(BuildContext context, String text) {
    return Text(
      text,
      style: TextStyle(
        fontSize: 13,
        color: FluentTheme.of(context).resources.textFillColorSecondary,
      ),
    );
  }
}
