import 'dart:async';
import 'dart:convert';
import 'dart:ui' show Locale;

import 'package:flutter/foundation.dart';
import 'package:flutter/scheduler.dart';

import 'chat/attachment.dart';
import 'daemon_history.dart';
import 'src/rust/api.dart' as rust;

/// What a streamed answer tells the rows: nothing of the conversation's
/// frame listens here, so a token costs the row that shows it.
class StreamedTokens extends ChangeNotifier {
  /// Announces that an answer moved, from inside this class so the ride can
  /// announce a frame's worth of tokens without exposing the notification.
  @override
  void notifyListeners() => super.notifyListeners();
}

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

  /// The work the selected agent handed off and has not seen end.
  List<Map<String, dynamic>> tasks = [];

  /// The id of the question the selected agent waits on, when one does: what
  /// it asked is drawn from the row that made the call.
  String? waiting;

  /// The sub-agent a delegate task opened, as its listing row: top-level
  /// listings do not carry sub-agents, so the screen reads this one.
  Map<String, dynamic>? subAgent;

  /// Whether the conversation has a row: what a Story’s stage reads.
  bool started = false;

  List<String> ids = [];

  /// The listing as the screen last read it: it moves when rows were added
  /// or removed, and every row's place may have moved with it.
  int _listing = 0;

  /// Rows whose view changed since a screen last read it: the stream says
  /// which row a token or a call moved, and no other row is read again.
  final Set<String> _moved = {};

  int get listing => _listing;

  @visibleForTesting
  bool moved(String id) => _moved.contains(id);

  /// Takes the mark a row was given: only the row that reads it consumes it,
  /// so asking for a row elsewhere leaves its redraw pending.
  bool takeMoved(String id) => _moved.remove(id);

  /// Whether a token moved an answer since the frame last drew: the rows are
  /// told when the next other change comes, so a burst of tokens does not
  /// wake the conversation's frame for nothing.
  bool _streamedSent = false;

  /// Where a streamed write is announced. The rows listen here and nowhere
  /// else, so a token redraws the answer taking it and leaves the frame it
  /// sits in — the sidebar, the list, the composer — where it is.
  /// Where a streamed write is announced: the rows listen here and nowhere
  /// else.
  final StreamedTokens streamed = StreamedTokens();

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

  /// How much of the conversation the daemon is sending whole has arrived:
  /// what the loading screen shows while it waits, bytes of base64.
  ({int done, int total})? syncProgress;

  /// How the copy stands against the version the daemon last named: whether
  /// it holds it, the version itself, and whether its stream is open.
  ({bool synced, String version, bool online})? syncState;

  /// The record the live stream is writing: its body is kept even before a
  /// row asks for it, so its moments and text are complete when one does.
  String? _liveId;

  /// The record a token is writing, or none: the one row that waits for
  /// tokens.
  String? get streamingId => _liveId;

  /// The selected agent's status as its own stream last said it. The status
  /// stays off the listing stream so Finished cannot overtake the text that
  /// precedes it.
  bool? _streamBusy;

  /// The live facts about the calls that the screen draws, as of the last
  /// live part: when they change, the row carrying them is read again.
  String _callState = '';

  /// Thinking blocks the user opened, by "row:block".
  final Set<String> _openThinking = {};

  /// Tool calls the user opened, by "row:call".
  final Set<String> _openTools = {};

  /// Reports the user opened, by row id.
  final Set<String> _openReports = {};

  /// The help card at the conversation's end, until a record comes.
  bool help = false;
  String? _lastId;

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
    tasks = [];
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

  /// The messages a rewind or a fork may cut at, as JSON from the domain.
  List<Map<String, dynamic>> rewindTargets() {
    final raw = _gui?.rewindTargets();
    if (raw == null || raw.isEmpty) return const [];
    final list = jsonDecode(raw);
    if (list is! List) return const [];
    return list
        .whereType<Map>()
        .map((row) => row.cast<String, dynamic>())
        .toList();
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
    ids = [];
    _idIndex = null;
    _listing++;
    _moved.clear();
    inbox = [];
    _liveId = null;
    _streamBusy = null;
    _callState = '';
    _openThinking.clear();
    _openTools.clear();
    _openReports.clear();
    waiting = null;
    started = false;
    _held.clear();
    chatAtEnd = true;
    historyReady = false;
    syncProgress = null;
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

  /// Holds a part the reader cannot see yet. Rows that lose or reorder rows
  /// are never held: a rewind or a fork is their own move and must show now.
  /// Rows that only grow the list, and the answer being written, wait until
  /// the reader comes back to the end; the live state is never hidden. A rows
  /// part is the listing whole, so the latest one held is the one applied.
  bool _hold(Map<String, dynamic> event) {
    if (event['type'] != 'step') return false;
    final step = (event['step'] as Map?) ?? const {};
    final kind = '${step['kind']}';
    final data = (step['data'] as Map?)?.cast<String, dynamic>() ?? const {};
    switch (kind) {
      case 'rows':
        final next = _rowsOf(data);
        if (!_grows(next)) {
          _held.clear();
          return false;
        }
      case 'row':
        // Only the last one matters: each says how far the answer is.
        _held.removeWhere((held) => _kindOf(held) == 'row');
      case 'text':
      // Only the last one matters: each moves the answer being written.
      default:
        return false;
    }
    _held.removeWhere((held) => _kindOf(held) == kind);
    _held.add(event);
    return true;
  }

  static String _kindOf(Map<String, dynamic> event) {
    final step = (event['step'] as Map?) ?? const {};
    return '${step['kind']}';
  }

  /// Whether `next` keeps every row the screen holds, in the same order: a
  /// list that only grew, or that is the one already shown.
  bool _grows(List<String> next) {
    if (next.length < ids.length) return false;
    for (var at = 0; at < ids.length; at++) {
      if (next[at] != ids[at]) return false;
    }
    return true;
  }

  /// The rows a rows part names: the listing whole, and the answer being
  /// written, which is a row before the document lists it.
  List<String> _rowsOf(Map<String, dynamic> data) {
    return ((data['ids'] as List?) ?? const []).cast<String>();
  }

  @visibleForTesting
  void handleEvent(String line) => _event(line);

  /// The row at `index`, as the client's copy shapes it: the screen reads
  /// this and draws it, and keeps no row of its own.
  rust.RowView? rowView(int index) {
    final gui = _gui;
    if (gui == null || index < 0 || index >= ids.length) return null;
    final id = ids[index];
    final open = <int>[
      for (final key in _openThinking)
        if (key.startsWith('$id:'))
          int.tryParse(key.substring(id.length + 1)) ?? -1,
    ]..removeWhere((block) => block < 0);
    return gui.row(index: index, open: open);
  }

  /// The question the selected agent waits on, as the view marks it: the
  /// call it is, and what it asked. None when nothing waits.
  ({String call, List<Map<String, dynamic>> questions})? waitingAsk() {
    if (ids.isEmpty) return null;
    final view = rowView(ids.length - 1);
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

  /// The Narrator's decisions, newest first, as the daemon lists them.
  Future<List<Map<String, dynamic>>> narratorDecisions() async {
    final reply = await send({'type': 'narrator_nodes'});
    return ((reply['nodes'] as List?) ?? const [])
        .map((node) => (node as Map).cast<String, dynamic>())
        .toList();
  }

  /// Rolls the Narrator save back to [record], or to before its first turn
  /// without one: why it failed, or null, and the message the undone turn
  /// began with — what goes back into the composer.
  Future<(rust.Failure?, String?)> rewindNarrator(String? record) async {
    try {
      final reply = await send({'type': 'narrator_rewind', 'record': ?record});
      final text = reply['text'];
      return (null, text is String && text.isNotEmpty ? text : null);
    } catch (e) {
      return (_asFailure(e), null);
    }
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
    streamed.dispose();
    super.dispose();
  }

  void _event(String line) {
    final event = (jsonDecode(line) as Map).cast<String, dynamic>();
    if (historyReady && !chatAtEnd && _hold(event)) return;
    // A streamed token is not news for the conversation's frame: only the
    // answer being written shows it, and only that row is told.
    if (_tokensOnly(event)) {
      _apply(event);
      _streamedSent = true;
      return;
    }
    final tookToken = _streamedSent;
    _streamedSent = false;
    _apply(event);
    notifyListeners();
    // The answer's last token came with the news this frame just took.
    if (tookToken) streamed.notifyListeners();
  }

  /// Whether [event] moves nothing but the answer being written.
  static bool _tokensOnly(Map<String, dynamic> event) {
    if (event['type'] != 'step') return false;
    final step = (event['step'] as Map?) ?? const {};
    final kind = '${step['kind']}';
    return kind == 'text' || kind == 'row';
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

  /// Replaces the timeline with the rows the daemon lists, dropping every
  /// open block whose row is gone. Every row's place may have moved: its
  /// view is read again when it draws.
  void _replaceIds(List<String> next) {
    ids = next;
    _idIndex = null;
    final live = ids.toSet();
    _moved.removeWhere((id) => !live.contains(id));
    _openThinking.removeWhere((key) {
      final at = key.indexOf(':');
      return at < 0 || !live.contains(key.substring(0, at));
    });
    final last = ids.isEmpty ? null : ids.last;
    if (help && last != _lastId && last != null) help = false;
    _lastId = last;
    if (_liveId != null && !live.contains(_liveId)) _liveId = null;
  }

  /// Applies one part of the selected agent's stream: the rows it lists, the
  /// answer being written, or the live state beside them — whichever moved.
  void _applyStep(Map step) {
    final data = (step['data'] as Map?)?.cast<String, dynamic>() ?? const {};
    switch ('${step['kind']}') {
      case 'sync':
        final done = (data['done'] as num?)?.toInt() ?? 0;
        final total = (data['total'] as num?)?.toInt() ?? 0;
        final version = '${data['version'] ?? ''}';
        syncState = (
          synced: data['synced'] == true,
          version: version,
          online: data['online'] == true,
        );
        syncProgress = total <= 0 || done >= total
            ? null
            : (done: done, total: total);
      case 'rows':
        syncProgress = null;
        _applyRows(data);
      case 'row':
        _applyWriting((data['row'] as Map?)?.cast<String, dynamic>());
      case 'text':
        _applyText(data);
      case 'live':
        _applyLive(data);
    }
  }

  /// Takes the rows the conversation lists. Nothing else moves: a row is
  /// read again where its own body or its own call changed, and not else.
  void _applyRows(Map<String, dynamic> data) {
    // The listing comes from the document: whatever streamed is in it. A
    // rows part marks a listing a screen may have missed — an attach, or rows
    // that came while it was away — so every row is read again.
    final next = _rowsOf(data);
    if (!listEquals(next, ids)) _replaceIds(next);
    _listing++;
    historyReady = true;
  }

  /// Takes the answer being written as far as the provider has written it:
  /// the one part a streamed token moves. None once nothing is written.
  void _applyWriting(Map<String, dynamic>? writing) {
    final id = writing == null ? null : '${writing['id'] ?? ''}';
    final live = id == null || id.isEmpty ? null : id;
    final previous = _liveId;
    _liveId = live;
    if (live != null) {
      // The document lists the answer as soon as its run opens it, so the
      // listing is the bridge's alone; this only marks the row for a redraw.
      _moved.add(live);
      return;
    }
    if (previous != null && previous != live) {
      // The answer ended: what the document holds is its body now.
      _moved.add(previous);
    }
  }

  bool _textScheduled = false;

  /// A token moved the answer being written: the row it names is read again
  /// in the frame that draws, not once per token.
  void _applyText(Map<String, dynamic> data) {
    final id = '${data['row'] ?? ''}';
    if (id.isEmpty) return;
    _moved.add(id);
    // One redraw per frame, however many tokens arrive in it. The frame is
    // asked for only when one is not on its way already: a frame asked for
    // while another stands is a second frame, and a token that answers with
    // one redraw per token would then keep the engine drawing for as long as
    // the answer runs — a screen that never rests, and a machine that never
    // idles.
    if (_textScheduled) return;
    _textScheduled = true;
    // A frame that is already on its way carries this callback with it; one
    // that is not is asked for here, once. Asking again while one stands
    // would have every token schedule a frame of its own.
    if (!SchedulerBinding.instance.hasScheduledFrame) {
      SchedulerBinding.instance.scheduleFrame();
    }
    SchedulerBinding.instance.scheduleFrameCallback((_) {
      _textScheduled = false;
      streamed.notifyListeners();
    }, rescheduling: false);
  }

  /// Takes the live state beside the rows: what the agent is doing, the
  /// inbox, the questions and what the running tools already returned.
  void _applyLive(Map<String, dynamic> live) {
    // The calls a row draws: when one starts, prints, or answers, the row
    // that carries them — the answer being written — is read again. The
    // domain says when their picture moved.
    final calls = '${live['calls_revision'] ?? ''}';
    if (calls != _callState) {
      _callState = calls;
      final last = _liveId ?? (ids.isEmpty ? null : ids.last);
      if (last != null) _moved.add(last);
    }
    inbox = _list(live['inbox']);
    final asked = '${live['waiting'] ?? ''}';
    waiting = asked.isEmpty ? null : asked;
    started = live['started'] == true;
    menu = _list(((live['menu'] as Map?)?['items']));
    tasks = _list(live['tasks']);
    _streamBusy = live['busy'] == true;
  }

  /// Opens or closes the thinking block at [block] of [row].
  void toggleThinking(String row, int block) {
    final key = '$row:$block';
    if (!_openThinking.remove(key)) _openThinking.add(key);
    _moved.add(row);
    notifyListeners();
  }

  /// Whether the call [call] of [row] is open.
  bool toolOpen(String row, String call) => _openTools.contains('$row:$call');

  /// Opens or closes the call [call] of [row]: its arguments and what it
  /// answered.
  void toggleTool(String row, String call) {
    final key = '$row:$call';
    if (!_openTools.remove(key)) _openTools.add(key);
    _moved.add(row);
    notifyListeners();
  }

  /// Whether the report in [row] is open.
  bool reportOpen(String row) => _openReports.contains(row);

  /// Opens or closes the report in [row].
  void toggleReport(String row) {
    if (!_openReports.remove(row)) _openReports.add(row);
    _moved.add(row);
    notifyListeners();
  }

  /// Where `id` stands in the timeline: a map built on first use and dropped
  /// when the timeline changes, so a streamed token costs a lookup, not a
  /// scan of every row.
  Map<String, int>? _idIndex;

  int indexOfId(String id) {
    final held = _idIndex;
    if (held != null) return held[id] ?? -1;
    final index = <String, int>{
      for (var at = 0; at < ids.length; at++) ids[at]: at,
    };
    _idIndex = index;
    return index[id] ?? -1;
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
