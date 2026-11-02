import 'dart:async';

import 'package:fluent_ui/fluent_ui.dart';

import '../app_state.dart';
import '../errors.dart';
import '../l10n/l10n.dart';
import '../ui/time_label.dart';
import 'form_page.dart';

/// The localized name of a kind. Wire values stay raw; unknown values pass
/// through so a newer daemon still shows something.
String kindLabel(AppLocalizations l10n, String kind) {
  return switch (kind) {
    'choice' => l10n.logKindChoice,
    'beat' => l10n.logKindBeat,
    'fact' => l10n.logKindFact,
    'state' => l10n.logKindState,
    'note' => l10n.logKindNote,
    _ => kind,
  };
}

/// The localized hint of who wrote an entry.
String sourceLabel(AppLocalizations l10n, String source) {
  return switch (source) {
    'choice' => l10n.logSourceChoice,
    'narrator' => l10n.logSourceNarrator,
    'user' => l10n.logSourceUser,
    _ => source,
  };
}

/// The entry's creation time in local time, as MM-DD HH:mm.
String logTimeLabel(Object? createdAt) => shortTimeLabel(createdAt);

/// A `narrator_logs` reply: its entries, newest first, and the cursor of the next
/// older page when there is one.
({List<Map<String, dynamic>> entries, String? nextBefore}) parseLogPage(
  Map<String, dynamic> reply,
) {
  final raw = reply['entries'];
  final entries = raw is List
      ? raw
            .whereType<Map>()
            .map((entry) => entry.cast<String, dynamic>())
            .toList()
      : <Map<String, dynamic>>[];
  final before = reply['next_before'];
  return (
    entries: entries,
    nextBefore: before is String && before.isNotEmpty ? before : null,
  );
}

/// The Story's log, as a read-only combined timeline of story and character
/// entries, filtered by scope, kind and a title/body search, newest first.
/// Entries are written by the Narrator and by choices; the daemon reports
/// changes through [Ride.narratorRevision], which refetches the first page after
/// a short pause.
class StoryLogsPanel extends StatefulWidget {
  const StoryLogsPanel({
    super.key,
    required this.ride,
    required this.narratorId,
  });

  final Ride ride;
  final String narratorId;

  @override
  State<StoryLogsPanel> createState() => _StoryLogsPanelState();
}

class _StoryLogsPanelState extends State<StoryLogsPanel> {
  final _search = TextEditingController();
  final List<Map<String, dynamic>> _entries = [];

  /// 'all', 'story' or 'character'.
  String _scope = 'all';
  String? _character;
  String? _kind;
  String? _next;
  bool _loading = false;
  String? _error;
  int _revision = 0;
  int _request = 0;
  Timer? _refresh;

  Ride get ride => widget.ride;

  @override
  void initState() {
    super.initState();
    ride.addListener(_onRide);
    _revision = ride.narratorRevision;
    _fetch();
  }

  @override
  void dispose() {
    ride.removeListener(_onRide);
    _refresh?.cancel();
    _search.dispose();
    super.dispose();
  }

  /// Refetches the first page when the daemon reports a Story change. The
  /// pause folds a burst of changes into one request.
  void _onRide() {
    if (ride.narratorRevision == _revision) return;
    _revision = ride.narratorRevision;
    _refresh?.cancel();
    _refresh = Timer(const Duration(milliseconds: 300), () {
      if (mounted) _fetch(reset: true);
    });
  }

  /// The cast of the Story, from the record the daemon lists.
  List<Map<String, dynamic>> get _cast {
    final record = ride.recordOf(widget.narratorId);
    final cast = record?['characters'];
    if (cast is! List) return const [];
    return cast
        .whereType<Map>()
        .map((card) => card.cast<String, dynamic>())
        .toList();
  }

  /// The character whose log is shown: the chosen one, or the first of the
  /// cast when the choice is missing or stale.
  String? _resolveCharacter() {
    final cast = _cast;
    _character = _characterOf(cast);
    return _character;
  }

  String? _characterOf(List<Map<String, dynamic>> cast) {
    if (cast.isEmpty) return null;
    final ids = cast.map((card) => '${card['id']}').toSet();
    if (_character == null || !ids.contains(_character)) {
      return '${cast.first['id']}';
    }
    return _character;
  }

  void _setScope(String scope) {
    if (scope == _scope) return;
    setState(() {
      _scope = scope;
      if (scope == 'character') {
        _resolveCharacter();
        if (_kind != null && !ride.logKinds('character').contains(_kind)) {
          _kind = null;
        }
      }
    });
    _fetch(reset: true);
  }

  Future<void> _fetch({bool older = false, bool reset = false}) async {
    if (older && _loading) return;
    final character = _scope == 'character' ? _resolveCharacter() : null;
    if (_scope == 'character' && character == null) {
      // Nothing to read: drop any request still in flight for another scope.
      _request++;
      setState(() {
        _entries.clear();
        _next = null;
        _loading = false;
        _error = null;
      });
      return;
    }
    final request = ++_request;
    setState(() {
      _loading = true;
      _error = null;
    });
    try {
      final reply = await ride.send({
        'type': 'narrator_logs',
        'narrator': widget.narratorId,
        'scope': _scope,
        'character': character,
        'kind': _kind,
        'query': _search.text.trim(),
        'before': older ? _next : null,
        'limit': 20,
      });
      if (!mounted || request != _request) return;
      final page = parseLogPage(reply);
      setState(() {
        if (reset) {
          _entries
            ..clear()
            ..addAll(page.entries);
        } else {
          _entries.addAll(page.entries);
        }
        _next = page.nextBefore;
        _loading = false;
      });
    } catch (e) {
      if (!mounted || request != _request) return;
      setState(() {
        _loading = false;
        _error = errorText(context, e);
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final theme = FluentTheme.of(context);
    final muted = TextStyle(
      fontSize: 11.5,
      color: theme.resources.textFillColorSecondary,
    );
    final cast = _cast;
    final characterIds = cast.map((card) => '${card['id']}').toSet();
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Wrap(
          spacing: 8,
          runSpacing: 8,
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            FormTabs(
              tab: _scope,
              mainAxisSize: MainAxisSize.min,
              onChanged: _setScope,
              tabs: [
                ('all', l10n.allScopes),
                ('story', l10n.storyLogScope),
                ('character', l10n.characterLogScope),
              ],
            ),
            if (_scope == 'character')
              SizedBox(
                width: 170,
                child: ComboBox<String>(
                  value: characterIds.contains(_character) ? _character : null,
                  isExpanded: true,
                  placeholder: Text(
                    l10n.notChosen,
                    style: const TextStyle(fontSize: 13),
                  ),
                  disabledPlaceholder: Text(
                    l10n.noCastYet,
                    style: const TextStyle(fontSize: 13),
                  ),
                  items: cast.isEmpty
                      ? null
                      : [
                          for (final card in cast)
                            ComboBoxItem(
                              value: '${card['id']}',
                              child: Text(
                                '${card['name'] ?? card['id']}',
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                                style: const TextStyle(fontSize: 13),
                              ),
                            ),
                        ],
                  onChanged: cast.isEmpty
                      ? null
                      : (value) {
                          if (value == null || value == _character) {
                            return;
                          }
                          setState(() => _character = value);
                          _fetch(reset: true);
                        },
                ),
              ),
          ],
        ),
        const SizedBox(height: 10),
        Row(
          children: [
            SizedBox(width: 150, child: _kindPicker(context)),
            const SizedBox(width: 8),
            Expanded(
              child: TextBox(
                controller: _search,
                style: const TextStyle(fontSize: 13),
                placeholder: l10n.searchLogs,
                onSubmitted: (_) => _fetch(reset: true),
              ),
            ),
          ],
        ),
        if (_error != null) ...[
          const SizedBox(height: 10),
          FormBanner(message: _error!),
        ],
        const SizedBox(height: 4),
        if (_loading && _entries.isEmpty)
          const Padding(
            padding: EdgeInsets.symmetric(vertical: 16),
            child: Center(
              child: SizedBox(
                width: 16,
                height: 16,
                child: ProgressRing(strokeWidth: 2),
              ),
            ),
          )
        else if (_entries.isEmpty)
          Padding(
            padding: const EdgeInsets.symmetric(vertical: 8),
            child: Text(
              l10n.noLogsYet,
              style: TextStyle(
                fontSize: 13,
                color: theme.resources.textFillColorSecondary,
              ),
            ),
          )
        else ...[
          for (var i = 0; i < _entries.length; i++) ...[
            if (i > 0) const Divider(size: 1),
            _entryRow(context, _entries[i], muted),
          ],
          if (_next != null)
            Padding(
              padding: const EdgeInsets.only(top: 10),
              child: Align(
                alignment: Alignment.centerLeft,
                child: OutlinedButton(
                  onPressed: _loading ? null : () => _fetch(older: true),
                  child: Text(l10n.loadOlder),
                ),
              ),
            ),
        ],
      ],
    );
  }

  Widget _kindPicker(BuildContext context) {
    final l10n = context.l10n;
    return ComboBox<String>(
      value: _kind ?? 'all',
      isExpanded: true,
      items: [
        ComboBoxItem(
          value: 'all',
          child: Text(l10n.allKinds, style: const TextStyle(fontSize: 13)),
        ),
        for (final kind in ride.logKinds(_scope))
          ComboBoxItem(
            value: kind,
            child: Text(
              kindLabel(l10n, kind),
              style: const TextStyle(fontSize: 13),
            ),
          ),
      ],
      onChanged: (value) {
        if (value == null) return;
        final kind = value == 'all' ? null : value;
        if (kind == _kind) return;
        setState(() => _kind = kind);
        _fetch(reset: true);
      },
    );
  }

  Widget _entryRow(
    BuildContext context,
    Map<String, dynamic> entry,
    TextStyle muted,
  ) {
    final l10n = context.l10n;
    final theme = FluentTheme.of(context);
    final kind = '${entry['kind'] ?? ''}';
    final source = '${entry['source'] ?? ''}';
    final name = '${entry['character_name'] ?? ''}'.trim();
    final character = '${entry['character_id'] ?? ''}'.trim();
    final where = character.isEmpty
        ? l10n.storyLogScope
        : (name.isEmpty ? l10n.characterLogScope : name);
    final title = '${entry['title'] ?? ''}';
    final body = '${entry['body'] ?? ''}'.trim();
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 8),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Text(
                kindLabel(l10n, kind),
                style: TextStyle(
                  fontSize: 11,
                  fontWeight: FontWeight.w500,
                  color: theme.resources.textFillColorSecondary,
                ),
              ),
              const SizedBox(width: 8),
              Text(logTimeLabel(entry['created_at']), style: muted),
              const SizedBox(width: 8),
              Flexible(
                child: Text(
                  where,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: muted,
                ),
              ),
            ],
          ),
          if (title.isNotEmpty) ...[
            const SizedBox(height: 5),
            Text(
              title,
              style: const TextStyle(
                fontSize: 13.5,
                fontWeight: FontWeight.w600,
              ),
            ),
          ],
          if (body.isNotEmpty) ...[
            const SizedBox(height: 2),
            Text(body, style: const TextStyle(fontSize: 13, height: 1.45)),
          ],
          const SizedBox(height: 4),
          Text(sourceLabel(l10n, source), style: muted),
        ],
      ),
    );
  }
}

/// A compact segmented control for two or three values, the same shape the
/// profile and chat header use for their tabs.
