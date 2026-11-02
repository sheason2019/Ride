import '../l10n/l10n.dart';

/// The names the workspace gives its models, in the daemon's order.
List<String> modelNames(List raw) => [
  for (final model in raw)
    if (model is Map && '${model['name'] ?? ''}'.trim().isNotEmpty)
      '${model['name']}'.trim(),
];

/// The model the domain runs one on when it names none.
String? defaultModelName(List raw) {
  for (final model in raw) {
    if (model is! Map || model['default'] != true) continue;
    final name = '${model['name'] ?? ''}';
    if (name.isNotEmpty) return name;
  }
  return null;
}

/// The model list as one line: names by name, then how many there are.
String modelsSummary(AppLocalizations l10n, List raw) {
  final names = <String>[
    for (final model in raw)
      if (model is Map && model['name'] != null) '${model['name']}',
  ]..sort();
  return switch (names.length) {
    0 => l10n.noModels,
    1 => l10n.oneModelNamed(names.first),
    _ => l10n.manyModelsNamed(names.length, names.join(', ')),
  };
}
