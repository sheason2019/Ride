import 'package:fluent_ui/fluent_ui.dart';
import 'package:go_router/go_router.dart';

import '../app_state.dart';
import '../errors.dart';
import '../l10n/l10n.dart';
import '../ui/reference_images.dart';
import 'form_page.dart';

/// A character card of one Story, read-only: its name, persona, and the
/// reference images the Story sees. The Narrator maintains the card as
/// the story unfolds; the profile opens this page to look, never to change.
class CharacterDetailPage extends StatefulWidget {
  const CharacterDetailPage({
    super.key,
    required this.ride,
    required this.narratorId,
    required this.characterId,
  });

  final Ride ride;
  final String narratorId;
  final String characterId;

  @override
  State<CharacterDetailPage> createState() => _CharacterDetailPageState();
}

class _CharacterDetailPageState extends State<CharacterDetailPage> {
  String _name = '';
  String _persona = '';
  String _avatar = '';
  final _attachments = <String>[];
  String? _error;
  bool _loaded = false;

  Ride get ride => widget.ride;

  @override
  void initState() {
    super.initState();
    _load();
  }

  /// Reads the card itself: the Story's listing carries only its name and
  /// persona, not its reference images.
  Future<void> _load() async {
    try {
      final reply = await ride.send({
        'type': 'character',
        'narrator': widget.narratorId,
        'id': widget.characterId,
      });
      final record = ((reply['character'] as Map?) ?? const {})
          .cast<String, dynamic>();
      if (!mounted) return;
      setState(() {
        _name = '${record['name'] ?? ''}';
        _persona = '${record['persona'] ?? ''}'.trim();
        _avatar = '${record['avatar'] ?? ''}'.trim();
        _attachments
          ..clear()
          ..addAll([
            for (final url in (record['attachments'] as List? ?? const []))
              '$url',
          ]);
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
    final theme = FluentTheme.of(context);
    final muted = theme.resources.textFillColorSecondary;
    return FormPage(
      title: l10n.characterDetails,
      onBack: _close,
      child: FormSection(
        title: _name.isEmpty ? l10n.characterProfile : _name,
        description: l10n.characterDetailsNote,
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
          else ...[
            FormEntry(
              label: l10n.avatar,
              child: MediaAvatar(
                ride: ride,
                owner: widget.narratorId,
                url: _avatar,
                size: 64,
              ),
            ),
            FormEntry(
              label: l10n.persona,
              child: SelectableText(
                _persona.isEmpty ? '—' : _persona,
                style: TextStyle(
                  fontSize: 13,
                  height: 1.55,
                  color: _persona.isEmpty ? muted : null,
                ),
              ),
            ),
            FormEntry(
              label: l10n.referenceImages,
              child: _attachments.isEmpty
                  ? Text(
                      l10n.noReferenceImages,
                      style: TextStyle(fontSize: 13, color: muted),
                    )
                  : ReferenceImages(
                      ride: ride,
                      owner: widget.narratorId,
                      urls: _attachments,
                    ),
            ),
          ],
        ],
      ),
    );
  }
}
