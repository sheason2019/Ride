import 'dart:async';

import 'package:fluent_ui/fluent_ui.dart';
import 'package:go_router/go_router.dart';
import 'package:super_sliver_list/super_sliver_list.dart';

import '../app/router.dart';
import '../app_state.dart';
import '../errors.dart';
import '../l10n/l10n.dart';
import '../theme.dart';
import '../ui/disclosure.dart';
import '../ui/icon_action.dart';
import '../ui/reference_images.dart';
import '../ui/usage_line.dart';
import 'ask_user_card.dart';
import 'attachment.dart';
import 'composer.dart';
import 'composer_input.dart';
import 'end_follow_physics.dart';
import 'help_card.dart';
import 'inbox.dart';
import 'loading_panel.dart';
import 'narrator_controls.dart';
import 'record_row.dart';
import 'slash.dart';
import 'sync_indicator.dart';

class ChatView extends StatefulWidget {
  const ChatView({super.key, required this.ride});

  final Ride ride;

  @override
  State<ChatView> createState() => _ChatViewState();
}

class _ChatViewState extends State<ChatView>
    with SlashDispatch<ChatView>, ComposerInput<ChatView> {
  final _scroll = _AnchoredScrollController();
  final _text = TextEditingController();
  final _focus = FocusNode();
  final _composerKey = GlobalKey<ComposerState>();
  final _listKey = GlobalKey();
  final _list = ListController();

  /// The list is in reading order; this is whether the reader is following
  /// its end. It is decided by the scroll position, never by content height.
  bool _atEnd = true;

  /// Whether the list has been laid out and put at its end; until then it is
  /// hidden under the spinner, so the first frame never flashes the oldest
  /// messages.
  bool _pinned = false;
  bool _pinScheduled = false;

  /// Whether the list is shown. It is, once it is at its end and the rows
  /// around it have their bodies; one spinner covers both, and what is shown
  /// is whole. Kept: a later scroll that reads more bodies shows them as they
  /// come rather than hiding the conversation again.
  bool _revealed = false;

  /// A block is being opened or closed: the list must not follow the height
  /// that changes. The disclosure arms the position's anchor before the
  /// toggle, and the physics corrects the layout with it in that same frame.
  late final ScrollPhysics _physics = EndFollowPhysics(
    following: () => _atEnd,
    anchored: () => _scroll.hasClients && _scroll.position is AnchorHost
        ? _scroll.position as AnchorHost
        : null,
  );

  final List<Attachment> _attachments = [];

  /// The thread this view was built for; its key keeps one state per thread.
  late final String _threadId;

  @override
  Ride get ride => widget.ride;

  @override
  void initState() {
    super.initState();
    _threadId = ride.selected ?? '';
    final draft = ride.draftOf(_threadId);
    _text.value = TextEditingValue(
      text: draft,
      selection: TextSelection.collapsed(offset: draft.length),
    );
    _attachments.addAll(ride.draftAttachmentsOf(_threadId));
    _text.addListener(_rememberDraft);
    _scroll.addListener(_onScroll);
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) ride.setChatAtEnd(true);
    });
  }

  /// Keeps the composer draft while another thread replaces this view.
  void _rememberDraft() {
    ride.saveDraft(_threadId, _text.text, _attachments);
  }

  @override
  void dispose() {
    _list.dispose();
    _scroll.dispose();
    _text.removeListener(_rememberDraft);
    _rememberDraft();
    _text.dispose();
    _focus.dispose();
    super.dispose();
  }

  /// Puts the list at its true end, then reveals it. The end is the last row,
  /// not the largest offset: the list knows every row it has measured and
  /// estimates the rest, so jumping to an extent would land on an estimate
  /// and build its way down. One jump to the last row settles it.
  void _pinToEnd(int count) {
    if (_pinned || _pinScheduled || !ride.historyReady) return;
    _pinScheduled = true;
    final last = count - 1;
    if (last < 0) {
      // Nothing to put at an end, and no list to place it: reveal what is
      // there rather than wait on a list that will never be built.
      _pinScheduled = false;
      _pinned = true;
      _revealed = true;
      return;
    }

    void settle(int tries, {bool jump = true}) {
      if (!mounted) return;
      if (!_scroll.hasClients || !_scroll.position.hasContentDimensions) {
        if (tries <= 0) {
          // No list to wait on: what is there is the whole of it.
          _pinScheduled = false;
          _pinned = true;
          return;
        }
        WidgetsBinding.instance.addPostFrameCallback(
          (_) => settle(tries - 1, jump: jump),
        );
        return;
      }
      final position = _scroll.position;
      if (jump && last >= 0 && _list.isAttached) {
        _list.jumpToItem(
          index: last,
          scrollController: _scroll,
          alignment: 1.0,
        );
      }
      // The last row sits inside the list's padding, and the extent its
      // layout reports arrives a frame later: the end is read again until it
      // holds, and only the tail is being measured here, never an estimate.
      if (position.pixels < position.maxScrollExtent - 0.5 && tries > 0) {
        position.jumpTo(position.maxScrollExtent);
        WidgetsBinding.instance.addPostFrameCallback(
          (_) => settle(tries - 1, jump: false),
        );
        return;
      }
      _pinScheduled = false;
      _atEnd = true;
      ride.setChatAtEnd(true);
      setState(() => _pinned = true);
    }

    WidgetsBinding.instance.addPostFrameCallback((_) => settle(3));
  }

  /// Returns to the end, letting held updates in. The physics keeps it there
  /// while content changes; this only covers content that is already waiting.
  void _toEnd() {
    _atEnd = true;
    ride.setChatAtEnd(true);
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted || !_scroll.hasClients) return;
      final position = _scroll.position;
      if (!position.hasContentDimensions) return;
      if (position.pixels < position.maxScrollExtent - 0.5) {
        position.jumpTo(position.maxScrollExtent);
      }
    });
  }

  /// Opens or closes a thinking block in a row the reader is looking at. The
  /// click takes the reader off the bottom so following updates cannot move
  /// the block while it is being read.
  void _toggleThinking(String row, int block) {
    _toggleHeld(row, () => ride.toggleThinking(row, block));
  }

  /// Opens or closes a tool call's account, held the same way: what is being
  /// read does not move under the reader.
  void _toggleTool(String row, String call) {
    _toggleHeld(row, () => ride.toggleTool(row, call));
  }

  /// Opens or closes a sub-agent's report in [row], held the same way.
  void _toggleReport(String row) {
    _toggleHeld(row, () => ride.toggleReport(row));
  }

  /// Opens or closes a block in [row] without the list following the height
  /// it changes by. The disclosure has already armed the position's anchor;
  /// the physics corrects the layout with it before the frame is painted.
  void _toggleHeld(String row, VoidCallback toggle) {
    if (_atEnd) {
      _atEnd = false;
      ride.setChatAtEnd(false);
    }
    toggle();
  }

  void _onScroll() {
    if (!_pinned || !_scroll.hasClients) return;
    final position = _scroll.position;
    if (!position.hasContentDimensions) return;
    final atEnd = position.extentAfter <= endSlack;
    if (atEnd != _atEnd) {
      _atEnd = atEnd;
      ride.setChatAtEnd(atEnd);
    }
  }

  @override
  TextEditingController get composerText => _text;

  @override
  FocusNode get composerFocus => _focus;

  @override
  List<Attachment> get composerAttachments => _attachments;

  @override
  void onComposerEdited() => _rememberDraft();

  Future<void> _submit() async {
    final text = _text.text.trim();
    final images = composerImages;
    if (text.isEmpty && images.isEmpty) return;
    // The message leaves the composer the moment it is sent: the inbox
    // already shows it on its way, so holding the text until the daemon
    // answers would only be the wait that line spares the reader.
    _text.clear();
    setState(_attachments.clear);
    _rememberDraft();
    _toEnd();
    _focus.requestFocus();
    if (images.isEmpty) {
      try {
        final command = await submitSlash(
          text,
          selected: _composerKey.currentState?.slashSelected ?? 0,
        );
        if (command) return;
      } catch (e) {
        if (!mounted) return;
        // A command line that did not leave comes back the way it was: the
        // composer is where its text is edited.
        if (_text.text.isEmpty) {
          _text.value = TextEditingValue(
            text: text,
            selection: TextSelection.collapsed(offset: text.length),
          );
          _focus.requestFocus();
        }
        await showFailureDialog(context, e);
        return;
      }
    }
    try {
      await ride.send({'type': 'chat', 'text': text, 'attachments': images});
    } catch (e) {
      // The message never stood in the inbox: what the send left behind is
      // the composer's to hold, where its text is edited.
      if (!mounted) return;
      if (_text.text.isEmpty) {
        _text.value = TextEditingValue(
          text: text,
          selection: TextSelection.collapsed(offset: text.length),
        );
        _focus.requestFocus();
      }
      await showFailureDialog(context, e);
      return;
    }
  }

  @override
  void slashHelp() {
    ride.setHelp(true);
    _toEnd();
  }

  @override
  Future<void> slashReload() {
    return ride.send({'type': 'reload'});
  }

  @override
  Future<void> slashNew(String args, String line) async {
    if (args.isNotEmpty) {
      await slashRun('new', line, known: true);
      return;
    }
    ride.startNewConversation();
    context.go('/');
  }

  @override
  Future<void> slashModels(String args) async {
    if (args.isEmpty) {
      unawaited(_composerKey.currentState?.openModels());
      return;
    }
    await ride.send({'type': 'slash', 'line': '/models $args'});
  }

  @override
  Future<void> slashRun(String name, String line, {required bool known}) {
    return ride.send({'type': 'slash', 'line': line});
  }

  /// The button that starts or continues a Story: a control, so no free prompt
  /// is needed to move it.
  Future<void> _advance() async {
    try {
      await ride.send({'type': 'control', 'action': 'story_advance'});
      _toEnd();
    } catch (e) {
      if (!mounted) return;
      await showFailureDialog(context, e);
    }
  }

  Future<void> _takeBack() async {
    final Map<String, dynamic> reply;
    try {
      reply = await ride.send({'type': 'withdraw'});
    } catch (e) {
      if (!mounted) return;
      await showFailureDialog(context, e);
      return;
    }
    final item = reply['withdrawn'] as Map?;
    final text = item?['text'];
    if (text is String && text.isNotEmpty) {
      _text.text = text;
      _focus.requestFocus();
    }
  }

  @override
  Widget build(BuildContext context) {
    final selected = ride.selected!;
    final record = ride.recordOf(selected);
    // The listing that names this conversation has not arrived yet: drawing
    // it as an ordinary agent would send a Story's first message wrong.
    if (record == null) return LoadingPanel(progress: ride.syncProgress);
    final narrator = '${record['role'] ?? ''}' == 'narrator';
    final storyId = '${record['story_id'] ?? ''}';
    final ordinary = !narrator;
    final avatar = '${record['avatar'] ?? ''}'.trim();
    final parent = '${record['parent_id'] ?? ''}'.trim();
    final busy = ride.busyOf(selected);
    final archived = narrator && record['archived'] == true;
    // A message waiting in the inbox counts as a start: it already left,
    // its row in the chat only a confirmation away.
    final started = ride.started || ride.inbox.isNotEmpty;
    // One loading state: the conversation appears when it is at its end and
    // its rows are whole, not one stage at a time.
    _revealed = _revealed || _pinned;
    final pending = ride.waitingAsk();
    final ask = pending == null
        ? null
        : AskUserCard(
            key: ValueKey('question:${pending.call}'),
            ride: ride,
            questions: pending.questions,
            waiting: ride.waiting,
            allowDismiss: !narrator,
          );
    final footers = <Widget>[
      if (ride.help)
        HelpCard(
          ride: ride,
          margin: const EdgeInsets.only(top: 12, bottom: 20),
        ),
      // A Story keeps its question at the end of the narrator; elsewhere the
      // question takes the Composer's place, its answer outranking the input.
      if (ask != null && narrator)
        Padding(padding: const EdgeInsets.only(top: 4, bottom: 16), child: ask),
      // The Story's own control is a row of its flow, not a bar under it: an
      // empty Story shows it as the list's only row.
      if (narrator)
        NarratorControls(
          ride: ride,
          busy: busy,
          archived: archived,
          started: started,
          onAdvance: _advance,
          onInterrupt: _interrupt,
        ),
    ];
    _pinToEnd(ride.rowCount + footers.length);
    return Column(
      children: [
        Container(
          height: 46,
          padding: EdgeInsets.symmetric(horizontal: narrator ? 12 : 18),
          child: Row(
            children: [
              if (narrator && storyId.isNotEmpty) ...[
                IconAction(
                  tooltip: context.l10n.storyProfile,
                  icon: FluentIcons.back,
                  onPressed: () => context.go(storyProfilePath(storyId)),
                ),
                const SizedBox(width: 6),
              ] else if (parent.isNotEmpty) ...[
                IconAction(
                  tooltip: context.l10n.backToParentAgent,
                  icon: FluentIcons.back,
                  onPressed: () {
                    ride.select(parent);
                    context.go('/');
                  },
                ),
                const SizedBox(width: 6),
              ],
              SizedBox(
                width: 13,
                height: 13,
                child: busy && ride.syncState?.online == true
                    ? const ProgressRing(strokeWidth: 2)
                    : Center(child: SyncIndicator(state: ride.syncState)),
              ),
              const SizedBox(width: 8),
              Expanded(
                child: Text(
                  '${record['name'] ?? selected}',
                  overflow: TextOverflow.ellipsis,
                  style: const TextStyle(
                    fontSize: 14,
                    fontWeight: FontWeight.w600,
                  ),
                ),
              ),
              if (narrator) ...[
                if (storyId.isNotEmpty)
                  IconAction(
                    tooltip: context.l10n.saveDetails,
                    icon: FluentIcons.save,
                    onPressed: () => context.go(savePath(storyId, selected)),
                  ),
              ],
              if (ordinary)
                Tooltip(
                  message: context.l10n.agentSelf,
                  useMousePosition: false,
                  child: Semantics(
                    button: true,
                    label: context.l10n.agentSelf,
                    child: MouseRegion(
                      cursor: SystemMouseCursors.click,
                      child: GestureDetector(
                        behavior: HitTestBehavior.opaque,
                        onTap: () => context.go(selfPath(selected)),
                        child: IgnorePointer(
                          child: MediaThumb(
                            ride: ride,
                            owner: selected,
                            url: avatar,
                            size: 30,
                            radius: 4,
                            placeholderIcon: FluentIcons.contact,
                            preview: false,
                          ),
                        ),
                      ),
                    ),
                  ),
                ),
            ],
          ),
        ),
        lineDivider,
        Expanded(
          child: !ride.historyReady
              // Nothing is known yet: the same spinner the list shows while
              // it settles covers this, so a conversation is one wait.
              ? LoadingPanel(progress: ride.syncProgress)
              : !started && !narrator
              ? Center(child: Text(context.l10n.saySomethingToStart))
              : Stack(
                  children: [
                    Positioned.fill(
                      child: Opacity(
                        opacity: _revealed ? 1 : 0,
                        child: ScrollConfiguration(
                          behavior: ScrollConfiguration.of(context)
                              .copyWith(scrollbars: false),
                          // A list whose rows are measured rather than
                          // estimated: every row's extent is kept once seen,
                          // and an insertion above the view keeps its place
                          // by the list's own correction. A row that changes
                          // height where it stands — a settling answer, an
                          // arriving image, a very long message laid out — is
                          // put back by the anchor in the physics.
                          child: SuperListView.builder(
                            // Reading order: oldest first, the end at the
                            // bottom. The first layout is put at the end and
                            // revealed, so the list never flashes its start.
                            key: _listKey,
                            physics: _physics,
                            controller: _scroll,
                            listController: _list,
                            // Keep about a screen and a half of rows alive on
                            // either side: image rows that leave the cache
                            // lose their state, and coming back to them must
                            // not cost a re-read.
                            cacheExtent: MediaQuery.sizeOf(context).height * 3,
                            padding: const EdgeInsets.symmetric(vertical: 8),
                            itemCount: ride.rowCount + footers.length,
                            findChildIndexCallback: (key) {
                              if (key is! ValueKey<String>) return null;
                              final at = ride.indexOfId(key.value);
                              return at < 0 ? null : at;
                            },
                            itemBuilder: (context, index) {
                              final Widget row;
                              // The rows are the document's: a place is asked
                              // for its id as it is drawn, and the copy is
                              // asked what that place holds when it draws it.
                              final id = index < ride.rowCount
                                  ? ride.rowIdAt(index)
                                  : null;
                              if (id != null) {
                                row = RecordRow(
                                  key: ValueKey(id),
                                  ride: ride,
                                  id: id,
                                  index: index,
                                  hideSender: narrator,
                                  onToggleThinking: _toggleThinking,
                                  onToggleTool: _toggleTool,
                                  onToggleReport: _toggleReport,
                                );
                              } else {
                                row = footers[index - ride.rowCount];
                              }
                              return readingColumn(child: row);
                            },
                          ),
                        ),
                      ),
                    ),
                    if (!_revealed) LoadingPanel(progress: ride.syncProgress),
                  ],
                ),
        ),
        if (ride.inbox.isNotEmpty) Inbox(ride: ride),
        if (narrator)
          Padding(
            padding: const EdgeInsets.only(top: 2, bottom: 10),
            child: readingColumn(
              child: Column(
                mainAxisSize: MainAxisSize.min,
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [UsageLine(ride: ride)],
              ),
            ),
          )
        else if (ask != null)
          _askComposer(context, ask)
        else
          Composer(
            key: _composerKey,
            ride: ride,
            text: _text,
            focus: _focus,
            busy: busy,
            attachments: _attachments,
            onAttach: attachImages,
            onPasteImages: pasteComposerImages,
            onRemove: (index) {
              setState(() => _attachments.removeAt(index));
              _rememberDraft();
            },
            onSubmit: _submit,
            onComplete: completeComposer,
            onTakeBack: _takeBack,
            onInterrupt: _interrupt,
            footer: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [UsageLine(ride: ride)],
            ),
          ),
      ],
    );
  }

  /// A waiting question where the Composer would be: the answer is the
  /// higher-priority input, so the free-form Composer steps aside for it.
  /// Anything taller than the window scrolls inside the card.
  Widget _askComposer(BuildContext context, Widget card) {
    return Column(
      mainAxisSize: MainAxisSize.min,
      children: [
        lineDivider,
        readingColumn(
          child: Padding(
            padding: const EdgeInsets.fromLTRB(0, 8, 0, 12),
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                ConstrainedBox(
                  constraints: BoxConstraints(
                    maxHeight: MediaQuery.sizeOf(context).height * 0.62,
                  ),
                  child: ScrollConfiguration(
                    behavior: ScrollConfiguration.of(context)
                        .copyWith(scrollbars: false),
                    child: SingleChildScrollView(child: card),
                  ),
                ),
                Padding(
                  padding: const EdgeInsets.only(top: 6),
                  child: UsageLine(ride: ride),
                ),
              ],
            ),
          ),
        ),
      ],
    );
  }

  Future<void> _interrupt() async {
    final failure = await ride.interrupt();
    if (!mounted || failure == null) return;
    await showFailureDialog(context, failure);
  }

  Future<void> slashRun(String name, String line, {required bool known}) {
    return ride.send({'type': 'slash', 'line': line});
  }

  /// The button that starts or continues a Story: a control, so no free prompt
  /// is needed to move it.
  Future<void> _advance() async {
    try {
      await ride.send({'type': 'control', 'action': 'story_advance'});
      _toEnd();
    } catch (e) {
      if (!mounted) return;
      await showFailureDialog(context, e);
    }
  }

  Future<void> _takeBack() async {
    final Map<String, dynamic> reply;
    try {
      reply = await ride.send({'type': 'withdraw'});
    } catch (e) {
      if (!mounted) return;
      await showFailureDialog(context, e);
      return;
    }
    final item = reply['withdrawn'] as Map?;
    final text = item?['text'];
    if (text is String && text.isNotEmpty) {
      _text.text = text;
      _focus.requestFocus();
    }
  }

  @override
  Widget build(BuildContext context) {
    final selected = ride.selected!;
    final record = ride.recordOf(selected);
    // The listing that names this conversation has not arrived yet: drawing
    // it as an ordinary agent would send a Story's first message wrong.
    if (record == null) return LoadingPanel(progress: ride.syncProgress);
    final narrator = '${record['role'] ?? ''}' == 'narrator';
    final storyId = '${record['story_id'] ?? ''}';
    final ordinary = !narrator;
    final avatar = '${record['avatar'] ?? ''}'.trim();
    final parent = '${record['parent_id'] ?? ''}'.trim();
    final busy = ride.busyOf(selected);
    final archived = narrator && record['archived'] == true;
    // A message waiting in the inbox counts as a start: it already left,
    // its row in the chat only a confirmation away.
    final started = ride.started || ride.inbox.isNotEmpty;
    // One loading state: the conversation appears when it is at its end and
    // its rows are whole, not one stage at a time.
    _revealed = _revealed || _pinned;
    final pending = ride.waitingAsk();
    final ask = pending == null
        ? null
        : AskUserCard(
            key: ValueKey('question:${pending.call}'),
            ride: ride,
            questions: pending.questions,
            waiting: ride.waiting,
            allowDismiss: !narrator,
          );
    final footers = <Widget>[
      if (ride.help)
        HelpCard(
          ride: ride,
          margin: const EdgeInsets.only(top: 12, bottom: 20),
        ),
      // A Story keeps its question at the end of the narrator; elsewhere the
      // question takes the Composer's place, its answer outranking the input.
      if (ask != null && narrator)
        Padding(padding: const EdgeInsets.only(top: 4, bottom: 16), child: ask),
      // The Story's own control is a row of its flow, not a bar under it: an
      // empty Story shows it as the list's only row.
      if (narrator)
        NarratorControls(
          ride: ride,
          busy: busy,
          archived: archived,
          started: started,
          onAdvance: _advance,
          onInterrupt: _interrupt,
        ),
    ];
    _pinToEnd(ride.rowCount + footers.length);
    return Column(
      children: [
        Container(
          height: 46,
          padding: EdgeInsets.symmetric(horizontal: narrator ? 12 : 18),
          child: Row(
            children: [
              if (narrator && storyId.isNotEmpty) ...[
                IconAction(
                  tooltip: context.l10n.storyProfile,
                  icon: FluentIcons.back,
                  onPressed: () => context.go(storyProfilePath(storyId)),
                ),
                const SizedBox(width: 6),
              ] else if (parent.isNotEmpty) ...[
                IconAction(
                  tooltip: context.l10n.backToParentAgent,
                  icon: FluentIcons.back,
                  onPressed: () {
                    ride.select(parent);
                    context.go('/');
                  },
                ),
                const SizedBox(width: 6),
              ],
              SizedBox(
                width: 13,
                height: 13,
                child: busy && ride.syncState?.online == true
                    ? const ProgressRing(strokeWidth: 2)
                    : Center(child: SyncIndicator(state: ride.syncState)),
              ),
              const SizedBox(width: 8),
              Expanded(
                child: Text(
                  '${record['name'] ?? selected}',
                  overflow: TextOverflow.ellipsis,
                  style: const TextStyle(
                    fontSize: 14,
                    fontWeight: FontWeight.w600,
                  ),
                ),
              ),
              if (narrator) ...[
                if (storyId.isNotEmpty)
                  IconAction(
                    tooltip: context.l10n.saveDetails,
                    icon: FluentIcons.save,
                    onPressed: () => context.go(savePath(storyId, selected)),
                  ),
              ],
              if (ordinary)
                Tooltip(
                  message: context.l10n.agentSelf,
                  useMousePosition: false,
                  child: Semantics(
                    button: true,
                    label: context.l10n.agentSelf,
                    child: MouseRegion(
                      cursor: SystemMouseCursors.click,
                      child: GestureDetector(
                        behavior: HitTestBehavior.opaque,
                        onTap: () => context.go(selfPath(selected)),
                        child: IgnorePointer(
                          child: MediaThumb(
                            ride: ride,
                            owner: selected,
                            url: avatar,
                            size: 30,
                            radius: 4,
                            placeholderIcon: FluentIcons.contact,
                            preview: false,
                          ),
                        ),
                      ),
                    ),
                  ),
                ),
            ],
          ),
        ),
        lineDivider,
        Expanded(
          child: !ride.historyReady
              // Nothing is known yet: the same spinner the list shows while
              // it settles covers this, so a conversation is one wait.
              ? LoadingPanel(progress: ride.syncProgress)
              : !started && !narrator
              ? Center(child: Text(context.l10n.saySomethingToStart))
              : Stack(
                  children: [
                    Positioned.fill(
                      child: Opacity(
                        opacity: _revealed ? 1 : 0,
                        child: ScrollConfiguration(
                          behavior: ScrollConfiguration.of(context)
                              .copyWith(scrollbars: false),
                          // A list whose rows are measured rather than
                          // estimated: every row's extent is kept once seen,
                          // and an insertion above the view keeps its place
                          // by the list's own correction. A row that changes
                          // height where it stands — a settling answer, an
                          // arriving image, a very long message laid out — is
                          // put back by the anchor in the physics.
                          child: SuperListView.builder(
                            // Reading order: oldest first, the end at the
                            // bottom. The first layout is put at the end and
                            // revealed, so the list never flashes its start.
                            key: _listKey,
                            physics: _physics,
                            controller: _scroll,
                            listController: _list,
                            // Keep about a screen and a half of rows alive on
                            // either side: image rows that leave the cache
                            // lose their state, and coming back to them must
                            // not cost a re-read.
                            cacheExtent: MediaQuery.sizeOf(context).height * 3,
                            padding: const EdgeInsets.symmetric(vertical: 8),
                            itemCount: ride.rowCount + footers.length,
                            findChildIndexCallback: (key) {
                              if (key is! ValueKey<String>) return null;
                              final at = ride.indexOfId(key.value);
                              return at < 0 ? null : at;
                            },
                            itemBuilder: (context, index) {
                              final Widget row;
                              // The rows are the document's: a place is asked
                              // for its id as it is drawn, and the copy is
                              // asked what that place holds when it draws it.
                              final id = index < ride.rowCount
                                  ? ride.rowIdAt(index)
                                  : null;
                              if (id != null) {
                                row = RecordRow(
                                  key: ValueKey(id),
                                  ride: ride,
                                  id: id,
                                  index: index,
                                  hideSender: narrator,
                                  onToggleThinking: _toggleThinking,
                                  onToggleTool: _toggleTool,
                                  onToggleReport: _toggleReport,
                                );
                              } else {
                                row = footers[index - ride.rowCount];
                              }
                              return readingColumn(child: row);
                            },
                          ),
                        ),
                      ),
                    ),
                    if (!_revealed) LoadingPanel(progress: ride.syncProgress),
                  ],
                ),
        ),
        if (ride.inbox.isNotEmpty) Inbox(ride: ride),
        if (narrator)
          Padding(
            padding: const EdgeInsets.only(top: 2, bottom: 10),
            child: readingColumn(
              child: Column(
                mainAxisSize: MainAxisSize.min,
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [UsageLine(ride: ride)],
              ),
            ),
          )
        else if (ask != null)
          _askComposer(context, ask)
        else
          Composer(
            key: _composerKey,
            ride: ride,
            text: _text,
            focus: _focus,
            busy: busy,
            attachments: _attachments,
            onAttach: attachImages,
            onPasteImages: pasteComposerImages,
            onRemove: (index) {
              setState(() => _attachments.removeAt(index));
              _rememberDraft();
            },
            onSubmit: _submit,
            onComplete: completeComposer,
            onTakeBack: _takeBack,
            onInterrupt: _interrupt,
            footer: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [UsageLine(ride: ride)],
            ),
          ),
      ],
    );
  }

  /// A waiting question where the Composer would be: the answer is the
  /// higher-priority input, so the free-form Composer steps aside for it.
  /// Anything taller than the window scrolls inside the card.
  Widget _askComposer(BuildContext context, Widget card) {
    return Column(
      mainAxisSize: MainAxisSize.min,
      children: [
        lineDivider,
        readingColumn(
          child: Padding(
            padding: const EdgeInsets.fromLTRB(0, 8, 0, 12),
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                ConstrainedBox(
                  constraints: BoxConstraints(
                    maxHeight: MediaQuery.sizeOf(context).height * 0.62,
                  ),
                  child: ScrollConfiguration(
                    behavior: ScrollConfiguration.of(context)
                        .copyWith(scrollbars: false),
                    child: SingleChildScrollView(child: card),
                  ),
                ),
                Padding(
                  padding: const EdgeInsets.only(top: 6),
                  child: UsageLine(ride: ride),
                ),
              ],
            ),
          ),
        ),
      ],
    );
  }

  Future<void> _interrupt() async {
    final failure = await ride.interrupt();
    if (!mounted || failure == null) return;
    await showFailureDialog(context, failure);
  }

  }
}

/// A scroll controller for the chat list whose position can be anchored by a
/// disclosure: the layout that moves a toggled row is corrected before the
/// frame is painted.
class _AnchoredScrollController extends ScrollController {
  @override
  ScrollPosition createScrollPosition(
    ScrollPhysics physics,
    ScrollContext context,
    ScrollPosition? oldPosition,
  ) {
    return _AnchoredScrollPosition(
      physics: physics,
      context: context,
      oldPosition: oldPosition,
      initialPixels: initialScrollOffset,
      keepScrollOffset: keepScrollOffset,
      debugLabel: debugLabel,
    );
  }
}

class _AnchoredScrollPosition extends ScrollPositionWithSingleContext
    implements AnchorHost {
  _AnchoredScrollPosition({
    required super.physics,
    required super.context,
    super.oldPosition,
    super.initialPixels,
    super.keepScrollOffset,
    super.debugLabel,
  });

  @override
  AnchorHold? anchor;
}
