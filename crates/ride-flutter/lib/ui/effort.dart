import 'package:fluent_ui/fluent_ui.dart';

import '../l10n/l10n.dart';

/// The efforts a model entry from the daemon declares, in its own order.
List<String> effortLevelsOf(Map<String, dynamic>? model) {
  final levels = model?['effort'];
  return levels is List ? [for (final level in levels) '$level'] : const [];
}

/// The efforts a model entry of `models` declares, by the workspace's name
/// for it.
List<String> modelEfforts(List<Map<String, dynamic>> models, String name) {
  for (final entry in models) {
    if ('${entry['name'] ?? ''}'.trim() == name) {
      return effortLevelsOf(entry);
    }
  }
  return const [];
}

/// What an effort is called. None is the model's own default; a level this
/// build does not know keeps its own name rather than reading as default.
String effortLabel(BuildContext context, String? level) {
  final l10n = context.l10n;
  if (level == null) return l10n.thinkingEffortDefault;
  return switch (level) {
    'low' => l10n.effortLow,
    'medium' => l10n.effortMedium,
    'high' => l10n.effortHigh,
    'xhigh' => l10n.effortXHigh,
    'max' => l10n.effortMax,
    _ => level,
  };
}

/// What choosing an effort means, for the menu. An unknown level has no
/// hint of its own.
String effortHint(BuildContext context, String? level) {
  final l10n = context.l10n;
  if (level == null) return l10n.thinkingEffortDefaultHint;
  return switch (level) {
    'low' => l10n.effortLowHint,
    'medium' => l10n.effortMediumHint,
    'high' => l10n.effortHighHint,
    'xhigh' => l10n.effortXHighHint,
    'max' => l10n.effortMaxHint,
    _ => '',
  };
}
