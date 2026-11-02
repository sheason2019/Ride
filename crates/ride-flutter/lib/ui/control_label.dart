import '../l10n/l10n.dart';

/// What a control row is called: the action's name is the domain's, the
/// words are this screen's. An action this build does not know keeps its
/// wire name rather than reading as something else.
String controlLabel(AppLocalizations l10n, String action) => switch (action) {
  'story_start' => l10n.storyStarted,
  'story_continue' => l10n.storyContinued,
  'story_advance' => l10n.storyAdvancing,
  'script_updated' => l10n.scriptUpdated,
  _ => action,
};
