part of 'app_state.dart';

/// The domain's static facts, read from the engine once and answered as
/// plain strings: the protocols a provider may name, the effort levels, and
/// what the domain finds wrong with a config draft.
///
/// Kept in a part so a growing `app_state.dart` stays navigable: the state and
/// its streams are what a screen draws, and these are what a form offers.
extension DomainMeta on Ride {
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

  /// Whether the agent with `id` is currently compacting its context.
  bool compactingOf(String id) {
    if (id == selected && _streamStateLabel != null) {
      return _streamStateLabel == 'compacting';
    }
    return recordOf(id)?['state_label'] == 'compacting';
  }

  /// What the domain finds wrong with `config`, in its own words.
  List<String> configIssues(Map<String, dynamic> config) {
    final gui = _gui;
    if (gui == null) return const [];
    final raw = gui.configIssues(config: jsonEncode(config));
    final list = jsonDecode(raw);
    if (list is! List) return const [];
    return list.whereType<String>().toList();
  }
}
