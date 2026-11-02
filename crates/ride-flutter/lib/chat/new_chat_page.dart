import 'dart:async';

import 'package:fluent_ui/fluent_ui.dart';
import 'package:go_router/go_router.dart';

import '../app_state.dart';
import '../errors.dart';
import '../l10n/l10n.dart';
import '../theme.dart';
import '../ui/model_summary.dart';
import '../ui/page_header.dart';
import 'attachment.dart';
import 'composer.dart';
import 'composer_input.dart';
import 'help_card.dart';
import 'slash.dart';

/// The new-conversation page: the first message makes an agent. A Story is
/// authored by an agent too; there is no separate Story creation page.
class NewChatPage extends StatefulWidget {
  const NewChatPage({super.key, required this.ride});

  final Ride ride;

  @override
  State<NewChatPage> createState() => _NewChatPageState();
}

class _NewChatPageState extends State<NewChatPage>
    with SlashDispatch<NewChatPage>, ComposerInput<NewChatPage> {
  final _text = TextEditingController();
  final _focus = FocusNode();
  final _composerKey = GlobalKey<ComposerState>();
  final List<Attachment> _attachments = [];
  String? _model;
  String? _effort;
  String? _name;
  bool _creating = false;
  String? _error;
  String? _notice;

  @override
  Ride get ride => widget.ride;

  @override
  TextEditingController get composerText => _text;

  @override
  FocusNode get composerFocus => _focus;

  @override
  List<Attachment> get composerAttachments => _attachments;

  @override
  void dispose() {
    _text.dispose();
    _focus.dispose();
    super.dispose();
  }

  String? get _defaultModel => defaultModelName(ride.models);

  void _chooseModel(String name) => setState(() => _model = name);

  Future<void> _submit() async {
    if (_creating) return;
    final text = _text.text.trim();
    final images = composerImages;
    if (text.isEmpty && images.isEmpty) return;
    if (images.isEmpty) {
      setState(() {
        _error = null;
        _notice = null;
      });
      if (await submitSlash(
        text,
        selected: _composerKey.currentState?.slashSelected ?? 0,
      )) {
        _text.clear();
        _focus.requestFocus();
        return;
      }
    }
    setState(() {
      _creating = true;
      _error = null;
      _notice = null;
    });
    final String id;
    try {
      // One move: the domain creates the agent and sends its first message,
      // and takes the agent back if the message cannot be sent.
      final reply = await ride.send({
        'type': 'start_agent',
        // The domain names the agent and, when no model is named, picks the
        // default.
        'name': _name ?? '',
        'model': ?_model,
        'effort': ?_effort,
        'text': text,
        'attachments': images,
      });
      id = '${reply['id'] ?? ''}';
      if (id.isEmpty || id == 'null') {
        if (!mounted) return;
        setState(() {
          _creating = false;
          _error = context.l10n.agentUnnamed;
        });
        _focus.requestFocus();
        return;
      }
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _creating = false;
        _error = context.l10n.agentStartFailed(errorText(context, e));
      });
      _focus.requestFocus();
      return;
    }
    if (!mounted) return;
    _text.clear();
    _attachments.clear();
    ride.select(id);
    context.go('/');
  }

  @override
  void slashHelp() {}

  @override
  Future<void> slashReload() async {
    try {
      final reply = await ride.send({'type': 'reload'});
      final models = (reply['models'] as List?) ?? const [];
      if (!mounted) return;
      setState(
        () => _notice = context.l10n.reloadedConfig(
          modelsSummary(context.l10n, models),
        ),
      );
    } catch (e) {
      if (!mounted) return;
      setState(() => _error = context.l10n.reloadFailed(errorText(context, e)));
    }
  }

  @override
  Future<void> slashNew(String args, String line) async {
    if (args.isNotEmpty) setState(() => _name = args);
  }

  @override
  Future<void> slashModels(String args) async {
    if (args.isEmpty) {
      unawaited(_composerKey.currentState?.openModels());
      return;
    }
    setState(() => _model = args);
  }

  @override
  Future<void> slashRewind({required bool fork}) async {
    _needsAgent(fork ? 'fork' : 'rewind');
  }

  @override
  Future<void> slashRun(String name, String line, {required bool known}) async {
    if (known) {
      _needsAgent(name);
    } else {
      setState(() => _error = context.l10n.unknownCommand);
    }
  }

  void _needsAgent(String name) {
    setState(() => _error = context.l10n.commandNeedsAgent(name));
  }

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final title = l10n.newAgent;
    final blurb = l10n.newAgentBlurb;
    final placeholder = l10n.newAgentPlaceholder;
    return Column(
      children: [
        RidePageHeader(
          title: title,
          onBack: context.canPop() ? () => context.pop() : null,
        ),
        lineDivider,
        Expanded(
          child: readingColumn(
            child: ListView(
              padding: const EdgeInsets.fromLTRB(0, 8, 0, 16),
              children: [
                HelpCard(ride: ride, margin: EdgeInsets.zero, note: blurb),
              ],
            ),
          ),
        ),
        if (_error != null || _notice != null)
          readingColumn(
            child: Padding(
              padding: const EdgeInsets.symmetric(vertical: 4),
              child: Row(
                children: [
                  Icon(
                    _error != null ? FluentIcons.error : FluentIcons.info,
                    size: 12,
                  ),
                  const SizedBox(width: 6),
                  Expanded(
                    child: Text(
                      _error ?? _notice!,
                      maxLines: 2,
                      overflow: TextOverflow.ellipsis,
                      style: const TextStyle(fontSize: 11.5),
                    ),
                  ),
                ],
              ),
            ),
          ),
        Composer(
          key: _composerKey,
          ride: ride,
          text: _text,
          focus: _focus,
          busy: _creating,
          model: _model ?? _defaultModel,
          onModel: _chooseModel,
          effort: _effort,
          onEffort: (level) => setState(() => _effort = level),
          placeholder: placeholder,
          attachments: _attachments,
          onAttach: attachImages,
          onPasteImages: pasteComposerImages,
          onRemove: (index) => setState(() => _attachments.removeAt(index)),
          onSubmit: _submit,
          onComplete: completeComposer,
          onTakeBack: () async {},
          onInterrupt: () {},
        ),
      ],
    );
  }
}
