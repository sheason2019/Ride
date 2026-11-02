import 'package:fluent_ui/fluent_ui.dart';
import 'package:go_router/go_router.dart';

import '../app_state.dart';
import '../errors.dart';
import '../l10n/l10n.dart';
import '../theme.dart';
import '../ui/bundle_files.dart';
import '../ui/reference_images.dart';
import 'form_page.dart';

/// One ordinary agent's self, read-only: the persona it wrote and the
/// long-term memories its current branch holds. The agent's tools write these
/// during the conversation; this page never changes them.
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
  final Set<String> _open = {};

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
            FormEntry(
              label: l10n.longTermMemory,
              section: true,
              child: _memory(context),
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

  Widget _memory(BuildContext context) {
    final l10n = context.l10n;
    final nodes = ((_self?['memory'] as List?) ?? const [])
        .whereType<Map>()
        .map((node) => node.cast<String, dynamic>())
        .toList();
    if (nodes.isEmpty) return _muted(context, l10n.noMemories);
    final children = <String?, List<Map<String, dynamic>>>{};
    for (final node in nodes) {
      final parent = node['parent_id'];
      children
          .putIfAbsent(parent is String ? parent : null, () => [])
          .add(node);
    }
    final roots = children[null] ?? const <Map<String, dynamic>>[];
    if (roots.isEmpty) return _muted(context, l10n.noMemories);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        for (var at = 0; at < roots.length; at++) ...[
          if (at > 0) lineDivider,
          _memoryNode(context, roots[at], children, 0),
        ],
      ],
    );
  }

  Widget _memoryNode(
    BuildContext context,
    Map<String, dynamic> node,
    Map<String?, List<Map<String, dynamic>>> children,
    int depth,
  ) {
    final theme = FluentTheme.of(context);
    final muted = theme.resources.textFillColorSecondary;
    final id = '${node['id']}';
    final isDir = node['kind'] == 'dir';
    final kids = children[id] ?? const <Map<String, dynamic>>[];
    final text = '${node['text'] ?? ''}'.trim();
    final canOpen = kids.isNotEmpty || text.isNotEmpty;
    final open = _open.contains(id);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        MouseRegion(
          cursor: canOpen ? SystemMouseCursors.click : MouseCursor.defer,
          child: GestureDetector(
            behavior: HitTestBehavior.opaque,
            onTap: canOpen ? () => _toggleMemory(id) : null,
            child: Padding(
              padding: EdgeInsets.fromLTRB(depth * 16.0, 5, 4, 5),
              child: Row(
                children: [
                  SizedBox(
                    width: 16,
                    child: canOpen
                        ? Icon(
                            open
                                ? FluentIcons.chevron_down
                                : FluentIcons.chevron_right,
                            size: 10,
                            color: muted,
                          )
                        : null,
                  ),
                  Icon(
                    isDir
                        ? (open ? FluentIcons.folder_open : FluentIcons.folder)
                        : FluentIcons.page,
                    size: 14,
                    color: isDir
                        ? theme.accentColor.defaultBrushFor(theme.brightness)
                        : muted,
                  ),
                  const SizedBox(width: 6),
                  Expanded(
                    child: Text(
                      '${node['name'] ?? ''}',
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        fontSize: 13,
                        fontWeight: isDir ? FontWeight.w600 : FontWeight.w400,
                      ),
                    ),
                  ),
                ],
              ),
            ),
          ),
        ),
        if (open && text.isNotEmpty)
          Padding(
            padding: EdgeInsets.fromLTRB(depth * 16.0 + 38, 0, 4, 8),
            child: SelectableText(
              text,
              style: TextStyle(
                fontSize: 12.5,
                height: 1.55,
                color: isDir ? muted : null,
              ),
            ),
          ),
        if (open)
          for (final kid in kids)
            _memoryNode(context, kid, children, depth + 1),
      ],
    );
  }

  void _toggleMemory(String id) {
    setState(() {
      if (!_open.add(id)) _open.remove(id);
    });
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
