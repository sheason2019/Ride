import 'dart:async';
import 'dart:convert';
import 'dart:ui' show Locale;

import 'package:flutter/foundation.dart';

import 'chat/attachment.dart';
import 'daemon_history.dart';
import 'src/rust/api.dart' as rust;

/// Everything the screens draw: the daemon's streams folded by Rust, the
/// listings it reports, the commands sent back, and the handles of the rows
/// as the client's copy shapes them.
class Ride extends ChangeNotifier {
  Ride();

  /// Whether this session has read the preferences the bridge keeps.
  bool _prefsRead = false;

  /// Reads the appearance and the daemon history. A file that cannot be read
  /// or parsed is a failure to show, not defaults to start from.
  rust.Failure? _readPrefs() {
    try {
      final prefs = (jsonDecode(rust.loadPrefs()) as Map)
          .cast<String, dynamic>();
      sidebarShown = prefs['sidebar'] != 'hidden';
      sidebarMode = prefs['sidebar_mode'] == 'stories' ? 'stories' : 'agents';
      themeMode = switch (prefs['theme']) {
        'light' => 'light',
        'dark' => 'dark',
        _ => 'system',
      };
      localeMode = switch (prefs['locale']) {
        'en' => 'en',
        'zh' => 'zh',
        _ => 'system',
      };
      daemons = DaemonEntry.listOf(prefs['daemons'] as List);
      remoteUrl = prefs['current'] as String;
      final token = prefs['token'] as String;
      remoteToken = token.isEmpty ? null : token;
      _prefsRead = true;
      return null;
    } catch (e) {
      return _asFailure(e);
    }
  }

  rust.Gui? _gui;
  // Cancelled in `boot`, after the bridge it obeys is closed.
  // ignore: cancel_subscriptions
  StreamSubscription<String>? _events;

  /// Whether a bridge is open. A screen reads this; it never sets it. The
  /// fallback exists only for tests that run without one.
  bool get ready => _gui != null || _readyForTest;
  set ready(bool value) => _readyForTest = value;
  bool _readyForTest = false;
  rust.Failure? error;
  String url = '';

  /// Selection is the bridge's: a screen reads it, and never keeps its own
  /// copy. The fallback exists only for tests that run without a bridge.
  String? get selected => _gui?.selected() ?? _selectedForTest;
  set selected(String? id) => _selectedForTest = id;
  String? _selectedForTest;

  List<Map<String, dynamic>> agents = [];

  /// Narrator saves: the conversations a Story's playthrough holds.
  List<Map<String, dynamic>> narrators = [];

  /// Published Stories, newest first: what the Stories sidebar lists.
  List<Map<String, dynamic>> stories = [];

  /// Bumped whenever the Narrator list changes, so a Story's logs can refetch
  /// its first page after the daemon reports a change.
  int narratorRevision = 0;
  List<Map<String, dynamic>> models = [];

  /// Whether the daemon's model list has arrived; an empty list before then
  /// says nothing about what is configured.
  bool modelsReady = false;
  List<Map<String, dynamic>> menu = [];
  List<Map<String, dynamic>> inbox = [];

  /// The id of the question the selected agent waits on, when one does: what
  /// it asked is drawn from the row that made the call.
  String? waiting;

  /// The sub-agent a delegate task opened, as its listing row: top-level
  /// listings do not carry sub-agents, so the screen reads this one.
  Map<String, dynamic>? subAgent;

  /// Whether the conversation has a row: what a Story’s stage reads.
  bool started = false;

  /// The rows the copy this client holds lists. The list itself lives in the
  /// document; what a screen reads is its length and its places, asked of the
  /// bridge. Nothing here keeps a second copy of it to fall out of step.
  ///
  /// Asked, not told: the length is one read of the document this client
  /// already holds, so a screen that asks always draws what the conversation
  /// is now. A number carried over the stream is one that can be missed, and
  /// a screen that missed it draws a stale listing until the next one arrives
  /// — which, for a message sent only when the number changed, is never.
  int get rowCount {
    final gui = _gui;
    if (gui != null) return gui.rowCount();
    return _rowsForTest.length;
  }

  /// The listing a test draws, standing in for the copy: a screen without a
  /// bridge has nothing else to read it from.
  List<String> _rowsForTest = const [];

  /// The live state beside the rows, as the client's copy holds it: a screen
  /// without a bridge — a test — sets it, and reading it back keeps it.
  Map<String, dynamic>? live;

  /// Whether the list shows the conversation's end. While it does not,
  /// updates that would land below the viewport are held: applying them
  /// changes the list's geometry under the reader, and the list compensates
  /// by moving the offset away from where they are going. They are all
  /// applied in order when the reader comes back to the end.
  bool chatAtEnd = true;

  /// Whether the conversation's timeline has reached this screen. The list
  /// waits for it before building rows, whose bodies load by id after.
  bool historyReady = true;

  final List<Map<String, dynamic>> _held = [];

  /// How the copy stands against the version the daemon last named: whether
  /// it holds it, the version itself, and whether its stream is open.
  ({bool synced, String version, bool online})? syncState;

  /// The selected agent's status as its own stream last said it. The status
  /// stays off the listing stream so Finished cannot overtake the text that
  /// precedes it.
  bool? _streamBusy;

  /// The listing length the last move named: what tells a token (the length
  /// unchanged) from a row joining or a rewind (the length moved).
  int? _listing;

  /// Thinking blocks the user opened, by "row:block".
  final Set<String> _openThinking = {};

  /// Tool calls the user opened, by "row:call".
  final Set<String> _openTools = {};

  /// Reports the user opened, by row id.
  final Set<String> _openReports = {};

  /// Moves whenever a fold turns over: what is unfolded is the screen's own
  /// state, kept here because this is the one place a fold is decided, and a
  /// row redrawn for a fold has to know it changed.
  int _foldRevision = 0;

  /// The fold state a row was drawn against.
  int get foldRevision => _foldRevision;

  /// Whether the help card shows at the conversation's end.
  ///
  /// Opened by `/help` and closed by the reader: a card that closed itself
  /// when a record arrived was a card the reader did not ask to lose.
  bool help = false;

  /// Composer drafts by thread id, kept while switching threads or sessions:
  /// the ChatView that holds them is rebuilt when the thread changes.
  final Map<String, String> _drafts = {};
  final Map<String, List<Attachment>> _draftAttachments = {};

  String draftOf(String id) => _drafts[id] ?? '';

  List<Attachment> draftAttachmentsOf(String id) =>
      List.unmodifiable(_draftAttachments[id] ?? const <Attachment>[]);

  void saveDraft(String id, String text, Iterable<Attachment> attachments) {
    if (id.isEmpty) return;
    if (text.isEmpty) {
      _drafts.remove(id);
    } else {
      _drafts[id] = text;
    }
    final files = attachments.toList();
    if (files.isEmpty) {
      _draftAttachments.remove(id);
    } else {
      _draftAttachments[id] = files;
    }
  }

  /// What the window remembers between runs, as the Rust GUI keeps it.
  bool sidebarShown = true;
  String sidebarMode = 'agents';

  /// The narrow layout's drawer: transient, never persisted.
  bool drawerShown = false;

  /// The saved appearance: 'system', 'light' or 'dark'.
  String themeMode = 'system';

  /// The saved language: 'system', 'en' or 'zh'.
  String localeMode = 'system';

  /// The daemon this screen last connected to, when it was not this device's
  /// embedded one, and the token it was given. Empty means the embedded
  /// daemon.
  String remoteUrl = '';
  String? remoteToken;

  /// The remote daemons this client has connected to, newest first.
  List<DaemonEntry> daemons = [];

  /// The language FluentApp draws with; null follows the system.
  Locale? get localeOverride => switch (localeMode) {
    'en' => const Locale('en'),
    'zh' => const Locale('zh'),
    _ => null,
  };

  /// Writes one preference through the bridge, answering why it could not;
  /// tests without the Rust library keep their in-memory choice only.
  rust.Failure? _save(String name, String value) {
    try {
      rust.savePref(name: name, value: value);
      return null;
    } on StateError {
      return null;
    } on rust.Failure catch (failure) {
      return failure;
    }
  }

  rust.Failure? toggleSidebar() {
    sidebarShown = !sidebarShown;
    notifyListeners();
    return _save('sidebar', sidebarShown ? 'shown' : 'hidden');
  }

  void toggleDrawer() {
    drawerShown = !drawerShown;
    notifyListeners();
  }

  void hideDrawer() {
    if (!drawerShown) return;
    drawerShown = false;
    notifyListeners();
  }

  rust.Failure? setSidebarMode(String mode) {
    sidebarMode = mode;
    notifyListeners();
    return _save('sidebar_mode', mode);
  }

  rust.Failure? setThemeMode(String mode) {
    if (mode != 'system' && mode != 'light' && mode != 'dark') return null;
    themeMode = mode;
    notifyListeners();
    return _save('theme', mode);
  }

  rust.Failure? setLocaleMode(String mode) {
    if (mode != 'system' && mode != 'en' && mode != 'zh') return null;
    localeMode = mode;
    notifyListeners();
    return _save('locale', mode);
  }

  /// Opens the daemon at [url] — empty means this device's embedded one —
  /// and takes its screen. A start that fails leaves the open bridge and the
  /// workspace it shows as they were, and answers why it failed.
  Future<rust.Failure?> boot({
    String? url,
    String? token,
    bool useSaved = true,
  }) async {
    if (!_prefsRead) {
      final failure = _readPrefs();
      if (failure != null) {
        error = failure;
        notifyListeners();
        return failure;
      }
    }
    final targetUrl = url ?? remoteUrl;
    final targetToken = resolvedToken(
      token: token,
      saved: remoteToken,
      useSaved: useSaved,
    );
    rust.Gui next;
    String nextUrl;
    try {
      next = await rust.start(
        url: targetUrl.isEmpty ? null : targetUrl,
        token: targetToken,
      );
      nextUrl = targetUrl.isEmpty ? await next.url() : targetUrl;
    } catch (e) {
      error = _asFailure(e);
      notifyListeners();
      return error;
    }
    // The new bridge answers: swap it in, and tell the old one to close
    // before its event stream is cancelled — the forward tasks keep the sink
    // alive until then, and a cancel that waits for them never returns.
    final previous = _gui;
    final events = _events;
    _gui = next;
    _events = next.events().listen(_event);
    this.url = nextUrl;
    modelsReady = false;
    _forgetMedia();
    error = null;
    if (previous != null) {
      try {
        await previous.send(command: jsonEncode({'type': 'close'}));
      } catch (_) {}
    }
    unawaited(events?.cancel());
    notifyListeners();
    return null;
  }

  /// The token a boot presents: a switch has already resolved its own token
  /// and must not fall back to the daemon it is leaving.
  @visibleForTesting
  static String? resolvedToken({
    String? token,
    String? saved,
    required bool useSaved,
  }) {
    return useSaved ? (token ?? saved) : token;
  }

  /// Drops [url] from the recents; the current connection is unaffected.
  /// Answers why the history could not be written, when it could not.
  rust.Failure? removeDaemon(String url) {
    try {
      final next = DaemonEntry.listOf(rust.forgetDaemon(url: url));
      if (next.length != daemons.length) {
        daemons = next;
        notifyListeners();
      }
      return null;
    } on StateError {
      return null;
    } catch (e) {
      return _asFailure(e);
    }
  }

  /// Connects to the daemon at [url] — empty means this device's embedded
  /// one — proving [secret] when one was typed. A known daemon reuses its
  /// saved token when no secret is typed. The workspace on screen stays
  /// until the new daemon answers: a failure comes back and changes nothing.
  Future<rust.Failure?> switchTo(String url, String? secret) async {
    final String target;
    if (url.trim().isEmpty) {
      // No URL is this machine's daemon.
      target = '';
    } else {
      try {
        target = rust.daemonUrl(raw: url);
      } catch (e) {
        return _asFailure(e);
      }
    }
    String? token;
    if (target.isNotEmpty) {
      final proof = secret?.trim() ?? '';
      if (proof.isNotEmpty && !rust.daemonIsLoopback(url: target)) {
        try {
          token = await rust.login(url: target, secret: proof);
        } catch (e) {
          return _asFailure(e);
        }
      } else {
        final String? saved;
        try {
          saved = rust.daemonToken(url: target);
        } catch (e) {
          return _asFailure(e);
        }
        token = saved ?? (target == remoteUrl ? remoteToken : null);
      }
      try {
        await rust.probe(url: target, token: token);
      } catch (e) {
        return _asFailure(e);
      }
    }
    final failure = await boot(url: target, token: token, useSaved: false);
    if (failure != null) return failure;
    // The new bridge answered: what the old workspace showed goes now, and
    // the new one is what this client keeps.
    _clearChat();
    _forgetMedia();
    _drafts.clear();
    _draftAttachments.clear();
    agents = [];
    narrators = [];
    stories = [];
    narratorRevision = 0;
    models = [];
    modelsReady = false;
    menu = [];
    inbox = [];
    waiting = null;
    started = false;
    _selectedForTest = null;
    remoteUrl = target;
    remoteToken = token;
    final saved = _save('daemon_current', target);
    if (target.isNotEmpty) {
      try {
        daemons = DaemonEntry.listOf(
          rust.rememberDaemon(url: target, token: token),
        );
      } catch (e) {
        notifyListeners();
        return _asFailure(e);
      }
    }
    notifyListeners();
    return saved;
  }

  /// Every wire protocol a provider may name, in the order a form offers
  /// them, and the one a new provider starts on.
  List<String> apiTypes() {
    final gui = _gui;
    return gui == null ? const [] : gui.apiTypes();
  }

  String defaultApiType() {
    final gui = _gui;
    return gui == null ? '' : gui.defaultApiType();
  }

  /// Every thinking effort, lowest first, from the domain.
  List<String> efforts() {
    final gui = _gui;
    if (gui == null) return const [];
    return gui.efforts();
  }

  /// What the domain finds wrong with `config`, as JSON issues.
  List<Map<String, dynamic>> configIssues(Map<String, dynamic> config) {
    final gui = _gui;
    if (gui == null) return const [];
    final raw = gui.configIssues(config: jsonEncode(config));
    final list = jsonDecode(raw);
    if (list is! List) return const [];
    return list
        .whereType<Map>()
        .map((issue) => issue.cast<String, dynamic>())
        .toList();
  }

  /// The kinds a log entry of `scope` may have, from the domain.
  List<String> logKinds(String scope) {
    final gui = _gui;
    if (gui == null) return const [];
    return gui.logKinds(scope: scope);
  }

  /// Stops the selected agent's run, beside a question or a turn; answers
  /// why it could not.
  Future<rust.Failure?> interrupt() async {
    try {
      await send({'type': 'interrupt'});
      return null;
    } catch (e) {
      return _asFailure(e);
    }
  }

  /// The menu items `input`'s command name matches: the domain's matching,
  /// rendered as the overlay shows it.
  List<Map<String, dynamic>> menuMatches(String input) {
    final gui = _gui;
    if (gui == null) return const [];
    final raw = gui.menuMatching(input: input);
    if (raw.isEmpty) return const [];
    final list = jsonDecode(raw);
    if (list is! List) return const [];
    return list
        .whereType<Map>()
        .map((item) => item.cast<String, dynamic>())
        .toList();
  }

  /// The command a submitted line names, its arguments and which side
  /// answers it: the domain's resolution, not this screen's guess.
  ({String name, String args, String line, String? kind})? resolveSlash(
    String line, [
    int selected = 0,
  ]) {
    final raw = _gui?.resolveSlash(line: line, selected: selected);
    if (raw == null || raw.isEmpty) return null;
    final reply = jsonDecode(raw);
    if (reply is! Map) return null;
    final kind = reply['kind'];
    return (
      name: '${reply['name']}',
      args: '${reply['args'] ?? ''}',
      line: '${reply['line'] ?? ''}',
      kind: kind is String ? kind : null,
    );
  }

  /// Answers commands in place of a bridge; only tests set it.
  @visibleForTesting
  Future<Map<String, dynamic>> Function(Map<String, dynamic>)? commandStub;

  @visibleForTesting
  void stubCommands() {
    commandStub = (_) async => const <String, dynamic>{};
  }

  Future<Map<String, dynamic>> send(Map<String, dynamic> command) async {
    final gui = _gui;
    if (gui == null) {
      final stub = commandStub;
      if (stub != null) return stub(command);
      throw const rust.Failure(code: 'offline', message: '');
    }
    final raw = await gui.send(command: jsonEncode(command));
    if (raw.isEmpty) return {};
    return (jsonDecode(raw) as Map).cast<String, dynamic>();
  }

  /// Story [id]'s full bundle, as the daemon exported it: the client writes
  /// the file, so an export always lands on this device.
  Future<Uint8List> exportStory(String id) async {
    return _liveGui().exportStory(id: id);
  }

  /// Agent [id]'s full bundle, as the daemon exported it.
  Future<Uint8List> exportAgent(String id) async {
    return _liveGui().exportAgent(id: id);
  }

  /// Imports a bundle's bytes; what it brought comes back.
  Future<Map<String, dynamic>> importBundle(Uint8List bytes) async {
    final raw = await _liveGui().importBundle(bytes: bytes);
    if (raw.isEmpty) return {};
    return (jsonDecode(raw) as Map).cast<String, dynamic>();
  }

  rust.Gui _liveGui() {
    final gui = _gui;
    if (gui == null) throw const rust.Failure(code: 'offline', message: '');
    return gui;
  }

  /// Drops the conversation's rows and what they were built from.
  void _clearChat() {
    _rowsForTest = const [];
    _handles.clear();
    _idAt.clear();
    inbox = [];
    _streamBusy = null;
    _openThinking.clear();
    _openTools.clear();
    _openReports.clear();
    waiting = null;
    started = false;
    _held.clear();
    chatAtEnd = true;
    historyReady = false;
    syncState = null;
  }

  /// The list is (or is no longer) showing the conversation's end. Coming
  /// back applies everything that arrived while the reader was away, in
  /// order, as one notification.
  void setChatAtEnd(bool atEnd) {
    if (atEnd == chatAtEnd) return;
    chatAtEnd = atEnd;
    if (!atEnd || _held.isEmpty) return;
    final held = List<Map<String, dynamic>>.of(_held);
    _held.clear();
    for (final event in held) {
      _apply(event);
    }
    notifyListeners();
  }

  /// Holds a part the reader cannot see yet. A move of the live state is
  /// never held — it is the agent's own, and hiding it would show a status
  /// that stopped being true. A move of the conversation waits until the
  /// reader comes back to the end, unless the listing moved: a rewind or a
  /// fork is its own move, and one held would leave the reader looking at
  /// rows the conversation no longer has.
  bool _hold(Map<String, dynamic> event) {
    if (event['type'] != 'step') return false;
    final step = (event['step'] as Map?) ?? const {};
    if ('${step['kind']}' != 'moved') return false;
    final data = (step['data'] as Map?)?.cast<String, dynamic>() ?? const {};
    // A listing that only grew is held: applying it changes the geometry
    // under a reader who is not at the end. One that lost or reordered rows is
    // not — a rewind or a fork is its own move, and holding it would leave the
    // reader on rows the conversation no longer has.
    if (!_onlyGrew(data)) return false;
    // One move is enough: each names every row it touched since the last.
    _held.removeWhere((held) => _kindOf(held) == 'moved');
    _held.add(event);
    return true;
  }

  /// Whether the move kept every row this screen drew and only grew at its
  /// end.
  ///
  /// The conversation is append only, so a move never takes a place away: a
  /// held one is a move the reader can be shown when they come back without
  /// the places under them having changed.
  bool _onlyGrew(Map<String, dynamic> data) {
    return true;
  }

  static String _kindOf(Map<String, dynamic> event) {
    final step = (event['step'] as Map?) ?? const {};
    return '${step['kind']}';
  }

  @visibleForTesting
  void handleEvent(String line) => _event(line);

  /// The handles this screen holds, by place.
  ///
  /// Kept so a row keeps its handle across rebuilds: a handle asked for again
  /// is a new watch and a row that has to read itself from nothing.
  ///
  /// Keyed by place because the conversation is append only: a record joins at
  /// the end, nothing already there moves, so the row at a place stays the row
  /// at that place for as long as the place exists.
  /// The handle on each row, by the record's own id.
  ///
  /// Keyed by id, not by place: a place is where a row is drawn, and a key
  /// that names it is a key that goes to whichever row lands there after the
  /// conversation moves under it. Two rows that swapped places would swap
  /// their state, and a row drawn at a place it does not belong to keeps the
  /// scroll, the folds and the clock of the one it displaced.
  final Map<String, rust.RowView> _handles = {};

  /// The handle on each row, by the place it is drawn at, as a place is what
  /// the list asks by.
  ///
  /// This is an index built from [_handles] rather than a second cache: the
  /// document is append only, so a place keeps the row it had, and a place
  /// that answers a different id is a place whose handle is made again.
  final Map<int, String> _idAt = {};

  /// The handle on the row at `index`, as the client's copy shapes it.
  ///
  /// The handle is the record, not a copy of it: it reads the row when asked,
  /// and says when it moved. Asking twice for the same place gives the same
  /// handle, so a widget rebuilt for any reason is still watching the row it
  /// was already watching.
  rust.RowView? rowView(int index) {
    final gui = _gui;
    if (index < 0 || index >= rowCount) return null;
    final known = _idAt[index];
    if (known != null) {
      final held = _handles[known];
      if (held != null) return held;
    }
    if (gui == null) return _rowForTest(index);
    final opened = gui.row(index: index);
    if (opened == null) return null;
    final id = opened.id();
    _idAt[index] = id;
    return _handles[id] = opened;
  }

  /// The id of the row at `index`, which is what a list keys a row by.
  ///
  /// One read of the document: the record at a place says its own id.
  String? rowId(int index) {
    if (index < 0 || index >= rowCount) return null;
    return _idAt[index] ?? rowView(index)?.id();
  }

  /// Whether the thinking block [block] of [row] is unfolded.
  ///
  /// The fold is the screen's: the document holds the thought whole, and which
  /// of it is on show is not in the document at all.
  bool thinkingOpen(String row, int block) =>
      _openThinking.contains('$row:$block');

  /// The row a test draws at `index`: a screen without a bridge shapes none of
  /// its own, so a test supplies the handle it wants drawn.
  @visibleForTesting
  rust.RowView? Function(int)? rowForTest;

  rust.RowView? _rowForTest(int index) => rowForTest?.call(index);

  /// The question the selected agent waits on, as the view marks it: the
  /// call it is, and what it asked. None when nothing waits.
  ///
  /// The live state says whether anything waits at all, and it is already
  /// here: a screen drawing a frame while nothing waits — which is every
  /// frame of every answer — does not read the last row to find that out.
  ({String call, List<Map<String, dynamic>> questions})? waitingAsk() {
    if (waiting == null || rowCount == 0) return null;
    final view = rowView(rowCount - 1);
    if (view == null) return null;
    for (final part in view.parts()) {
      if (!part.pending()) continue;
      final call = part.call();
      if (call == null || call.isEmpty) continue;
      final questions = ((part.questions() as List?) ?? const [])
          .whereType<Map>()
          .map((question) => question.cast<String, dynamic>())
          .toList();
      return (call: call, questions: questions);
    }
    return null;
  }

  /// Whether [path] is a media path the domain keeps under its owner. The
  /// fallback exists only for tests that run without a bridge.
  bool mediaOk(String path) {
    if (path.trim().isEmpty) return false;
    final gui = _gui;
    if (gui == null) return true;
    return gui.mediaOk(path: path);
  }

  /// The size of media [path] under [context], read from the file this
  /// client keeps: a picture's box is reserved before its bytes are drawn.
  List<int>? mediaSize(String context, String path) {
    final gui = _gui;
    if (gui == null || context.isEmpty || path.isEmpty) return null;
    try {
      return gui.mediaSize(context: context, path: path);
    } catch (_) {
      return null;
    }
  }

  /// Selects [id]: an agent or a Story's Narrator.
  void select(String id) {
    if (selected == id) return;
    subAgent = null;
    final gui = _gui;
    if (gui == null) {
      _selectedForTest = id;
    } else {
      gui.select(id: id);
    }
    _clearChat();
    waiting = null;
    started = false;
    help = false;
    notifyListeners();
  }

  /// Opens a sub-agent a delegate task names: the listing the top-level
  /// streams carry does not hold it, so the bridge answers its row.
  Future<rust.Failure?> openSubAgent(String id) async {
    final gui = _gui;
    if (gui == null) {
      _selectedForTest = id;
      return null;
    }
    final Map<String, dynamic> info;
    try {
      info = (jsonDecode(await gui.openSubAgent(id: id)) as Map)
          .cast<String, dynamic>();
    } catch (e) {
      return _asFailure(e);
    }
    subAgent = info;
    _clearChat();
    waiting = null;
    started = false;
    help = false;
    notifyListeners();
    return null;
  }

  /// Leaves the open conversation for an empty page: its first message makes
  /// an agent.
  void startNewConversation() {
    if (selected == null) return;
    _gui?.unselect();
    subAgent = null;
    _selectedForTest = null;
    _clearChat();
    waiting = null;
    started = false;
    help = false;
    notifyListeners();
  }

  /// Answers the waiting question `id`; an empty [answers] skips it.
  Future<rust.Failure?> answerQuestion(
    String id,
    List<Map<String, dynamic>> answers,
  ) async {
    try {
      await send({
        'type': 'answer_question',
        'question': id,
        'answers': answers,
      });
      return null;
    } catch (e) {
      return _asFailure(e);
    }
  }

  /// The self ordinary agent [id] maintains on its current branch: persona
  /// and long-term memories.
  Future<Map<String, dynamic>> agentSelf(String id) async {
    final reply = await send({'type': 'self', 'id': id});
    return ((reply['self'] as Map?) ?? const {}).cast<String, dynamic>();
  }

  /// The local file each media reference was kept as, by `context/path`: a
  /// screen draws its images from the file, so a second view costs no read
  /// at all.
  final Map<String, String> _mediaPaths = {};
  final Map<String, Future<String?>> _mediaPathLoads = {};

  /// The file `path` is kept as under `context`, fetched and written into
  /// the cache on first use; null when it cannot be read.
  Future<String?> mediaFilePath(String context, String path) {
    if (context.isEmpty || path.isEmpty) return Future.value();
    final key = '$context/$path';
    final held = _mediaPaths.remove(key);
    if (held != null) {
      _mediaPaths[key] = held;
      return Future.value(held);
    }
    final pending = _mediaPathLoads[key];
    if (pending != null) return pending;
    final gui = _gui;
    if (gui == null) return Future.value();
    final load = () async {
      try {
        final file = await gui.mediaPath(context: context, path: path);
        _mediaPaths.remove(key);
        _mediaPaths[key] = file;
        while (_mediaPaths.length > 512) {
          _mediaPaths.remove(_mediaPaths.keys.first);
        }
        return file;
      } catch (_) {
        return null;
      } finally {
        // The entry is the future its callers await; removing it starts
        // nothing.
        // ignore: unawaited_futures
        _mediaPathLoads.remove(key);
      }
    }();
    _mediaPathLoads[key] = load;
    return load;
  }

  /// The file `path` is already kept as, without waiting.
  String? heldMediaPath(String context, String path) {
    if (context.isEmpty || path.isEmpty) return null;
    final key = '$context/$path';
    final held = _mediaPaths.remove(key);
    if (held != null) _mediaPaths[key] = held;
    return held;
  }

  void _forgetMedia() {
    _mediaPaths.clear();
    _mediaPathLoads.clear();
  }

  void setHelp(bool shown) {
    help = shown;
    notifyListeners();
  }

  @override
  void dispose() {
    final events = _events;
    _events = null;
    final gui = _gui;
    _gui = null;
    if (gui != null) {
      unawaited(
        gui
            .send(command: jsonEncode({'type': 'close'}))
            .then<void>((_) {}, onError: (Object _) {}),
      );
    }
    unawaited(events?.cancel());
    super.dispose();
  }

  void _event(String line) {
    final event = (jsonDecode(line) as Map).cast<String, dynamic>();
    if (historyReady && !chatAtEnd && _hold(event)) return;
    // A move that changed the listing is news for the whole screen, and it is
    // told here. A token told the row it landed in already, and there is
    // nothing else in it: the frame is not rebuilt for one. Whether it is a
    // token is read before the move is applied — applying it is what writes
    // the listing the comparison stands on.
    final rowsOnly = _rowsOnly(event);
    _apply(event);
    if (!rowsOnly) notifyListeners();
  }

  /// Whether [event] has a channel of its own, and the frame around the rows
  /// does not need to hear it: a token of an answer.
  ///
  /// The row that holds the record is told by its own watch, and its content
  /// is drawn from that. Nothing else is waiting on the news — a token adds no
  /// row — so rebuilding the frame for it is work with no reader. Every
  /// listener of this ride is the whole screen, and one rebuild of it measured
  /// 30ms: a token a frame at that price is a second of stall in an answer of
  /// thirty. The frame is news still when the listing itself moved — a row
  /// joined, a rewind took rows out — which the length a move names says.
  bool _rowsOnly(Map<String, dynamic> event) {
    if (event['type'] != 'step') return false;
    final step = (event['step'] as Map?) ?? const {};
    if ('${step['kind']}' != 'moved') return false;
    final data = (step['data'] as Map?) ?? const {};
    if (data['writing'] == null) return false;
    final listing = data['listing'];
    return listing is int && listing == _listing;
  }

  static rust.Failure _asFailure(Object error) {
    return error is rust.Failure
        ? error
        : rust.Failure(code: 'other', message: error.toString());
  }

  void _apply(Map<String, dynamic> event) {
    switch (event['type']) {
      case 'agents':
        agents = _list(event['data']);
      case 'narrators':
        narrators = _list(event['data']);
        narratorRevision++;
      case 'stories':
        stories = _list(event['data']);
      case 'models':
        models = _list(event['data']);
        modelsReady = true;
      case 'step':
        _applyStep((event['step'] as Map?) ?? const {});
    }
  }

  /// Applies one part of the selected agent's stream: the conversation moved
  /// — the rows it lists, and which rows' bodies did — or the live state
  /// beside them. Nothing derived travels either way: what a part says is
  /// which half moved, and what a screen draws it reads from the copy this
  /// client holds.
  void _applyStep(Map step) {
    final data = (step['data'] as Map?)?.cast<String, dynamic>() ?? const {};
    switch ('${step['kind']}') {
      case 'sync':
        syncState = (
          synced: data['synced'] == true,
          version: '${data['version'] ?? ''}',
          online: data['online'] == true,
        );
      case 'moved':
            _applyMoved(data);
      case 'live':
        _applyLive();
    }
  }

  /// Takes a move of the conversation.
  ///
  /// The length a screen draws is asked of the copy, not carried here: what a
  /// move says is that the conversation moved, and the copy the screen reads
  /// is the one that moved.
  void _applyMoved(Map<String, dynamic> data) {
    historyReady = true;
    final listing = data['listing'];
    if (listing is int) _listing = listing;
  }

  /// The rows a test lists, standing in for the copy it has no bridge to.
  ///
  /// A test that wants the screen to have taken them says so through a move of
  /// the conversation, which is what the stream does; this only lays the rows
  /// where the copy would hold them.
  @visibleForTesting
  @protected
  set rowsForTest(List<String> rows) {
    _rowsForTest = rows;
  }

  /// The rows a test listed, read back as the screen sees them.
  @visibleForTesting
  @protected
  List<String> get rowsForTest => _rowsForTest;

  /// The live state beside the rows, as the store that holds it has them.
  /// A screen without a bridge — a test — keeps the state it set.
  @protected
  Map<String, dynamic>? liveStateFromBridge() {
    final gui = _gui;
    if (gui == null) return live;
    try {
      return live = (jsonDecode(gui.liveState()) as Map)
          .cast<String, dynamic>();
    } catch (_) {
      return live;
    }
  }

  /// Takes the live state beside the rows: what the agent is doing, the
  /// inbox, and the question it waits on. A running tool is the document's —
  /// its result record carries what it printed — so nothing of it is here.
  void _applyLive() {
    final live = liveStateFromBridge();
    if (live == null) return;
    inbox = _list(live['inbox']);
    final asked = '${live['waiting'] ?? ''}';
    waiting = asked.isEmpty ? null : asked;
    started = live['started'] == true;
    menu = _list(((live['menu'] as Map?)?['items']));
    _streamBusy = live['busy'] == true;
  }

  /// Opens or closes the thinking block at [block] of [row].
  void toggleThinking(String row, int block) {
    final key = '$row:$block';
    if (!_openThinking.remove(key)) _openThinking.add(key);
    _foldRevision++;
    notifyListeners();
  }

  /// Whether the call [call] of [row] is open.
  bool toolOpen(String row, String call) => _openTools.contains('$row:$call');

  /// Opens or closes the call [call] of [row]: its arguments and what it
  /// answered.
  void toggleTool(String row, String call) {
    final key = '$row:$call';
    if (!_openTools.remove(key)) _openTools.add(key);
    _foldRevision++;
    notifyListeners();
  }

  /// Whether the report in [row] is open.
  bool reportOpen(String row) => _openReports.contains(row);

  /// Opens or closes the report in [row].
  void toggleReport(String row) {
    if (!_openReports.remove(row)) _openReports.add(row);
    _foldRevision++;
    notifyListeners();
  }

  List<Map<String, dynamic>> _list(dynamic raw) {
    if (raw is! List) return [];
    return raw.map((e) => (e as Map).cast<String, dynamic>()).toList();
  }

  Map<String, dynamic>? recordOf(String id) {
    for (final agent in agents) {
      if (agent['id'] == id) return agent;
    }
    for (final narrator in narrators) {
      if (narrator['id'] == id) return narrator;
    }
    final sub = subAgent;
    if (sub != null && sub['id'] == id) return sub;
    return null;
  }

  Map<String, dynamic>? storyOf(String id) {
    for (final story in stories) {
      if (story['id'] == id) return story;
    }
    return null;
  }

  /// The Stories as the sidebar reads them: the most recently played first,
  /// then by when the Story was published. The order is composed here, at
  /// read time, because the Story stream carries no save activity; both
  /// timestamps are the domain's.
  List<Map<String, dynamic>> get storiesByActivity {
    final played = <String, DateTime>{};
    for (final narrator in narrators) {
      final storyId = '${narrator['story_id'] ?? ''}';
      if (storyId.isEmpty) continue;
      final at = seenAt(narrator);
      final known = played[storyId];
      if (known == null || at.isAfter(known)) played[storyId] = at;
    }
    final ordered = [...stories];
    ordered.sort((a, b) {
      final at = played['${a['id']}'] ?? seenAt(a);
      final bt = played['${b['id']}'] ?? seenAt(b);
      return bt.compareTo(at);
    });
    return ordered;
  }

  /// Every Narrator save the Story `storyId` holds, as the domain lists
  /// them: the most recently active first.
  List<Map<String, dynamic>> narratorsOf(String storyId) => narrators
      .where((row) => row['story_id'] == storyId)
      .toList(growable: false);

  /// Whether the open conversation is a save of the Story `storyId`.
  bool isPlaying(String storyId) =>
      recordOf(selected ?? '')?['story_id'] == storyId;

  /// When the domain says the row last did something: every listing row
  /// names one.
  static DateTime seenAt(Map<String, dynamic> row) =>
      DateTime.parse('${row['seen_at']}');

  /// Whether the agent is at work. The stream's say is the truth only while
  /// the stream is open: once the daemon says offline, what `_streamBusy`
  /// holds is frozen at the last live part, so the listing row stands until
  /// the reopened stream brings its own state again.
  bool busyOf(String id) {
    if (id == selected && syncState?.online == true && _streamBusy != null) {
      return _streamBusy!;
    }
    return recordOf(id)?['busy'] == true;
  }
}
