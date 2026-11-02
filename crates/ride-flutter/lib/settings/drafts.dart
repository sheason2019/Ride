import 'package:fluent_ui/fluent_ui.dart';

import '../l10n/l10n.dart';

const _apiLabels = <String, String>{
  'openai_chat_complete': 'OpenAI Chat Completions',
  'openai_responses': 'OpenAI Responses',
  'anthropic_messages': 'Anthropic Messages',
};

class ModelDraft {
  ModelDraft({
    String name = '',
    String id = '',
    String contextLength = '',
    String maxOutputTokens = '',
    List<String> input = const [],
    Set<String> efforts = const {},
    this.open = false,
  }) : name = TextEditingController(text: name),
       id = TextEditingController(text: id),
       contextLength = TextEditingController(text: contextLength),
       maxOutputTokens = TextEditingController(text: maxOutputTokens),
       modalities = [...input],
       _otherModalities = [
         for (final modality in input)
           if (modality != 'image') modality,
       ],
       efforts = {...efforts};

  final TextEditingController name;
  final TextEditingController id;
  final TextEditingController contextLength;
  final TextEditingController maxOutputTokens;

  /// The modalities the config declares, kept as loaded: only `image` is
  /// edited here, so anything else the config names survives a save.
  final List<String> modalities;
  final List<String> _otherModalities;
  final Set<String> efforts;
  bool open;

  bool get seesImages => modalities.contains('image');

  void setSeesImages(bool value) {
    modalities
      ..clear()
      ..addAll(_otherModalities);
    if (value) modalities.add('image');
  }

  String summary(AppLocalizations l10n) {
    final parts = <String>[];
    final upstream = id.text.trim();
    if (upstream.isNotEmpty && upstream != name.text.trim()) {
      parts.add(upstream);
    }
    final context = int.tryParse(contextLength.text.trim());
    if (context != null && context > 0) {
      parts.add(l10n.ctxCount(tokenCount(context)));
    }
    final output = int.tryParse(maxOutputTokens.text.trim());
    if (output != null && output > 0) {
      parts.add(l10n.outCount(tokenCount(output)));
    }
    if (seesImages) parts.add(l10n.vision);
    return parts.join(' · ');
  }

  void dispose() {
    name.dispose();
    id.dispose();
    contextLength.dispose();
    maxOutputTokens.dispose();
  }
}

class ProviderDraft {
  ProviderDraft({
    String name = '',
    required this.apiType,
    this.rawApiType = '',
    this.apiTypeTouched = false,
    this.authHeader = '',
    String baseUrl = '',
    String apiKey = '',
    this.open = false,
    List<ModelDraft>? models,
  }) : name = TextEditingController(text: name),
       baseUrl = TextEditingController(text: baseUrl),
       apiKey = TextEditingController(text: apiKey),
       models = models ?? [];

  final TextEditingController name;
  String apiType;

  /// The config's own protocol name, kept when the picker does not know it.
  String rawApiType;
  bool apiTypeTouched;

  /// The auth header config gave the endpoint, kept when the form has no
  /// field for it.
  String authHeader;
  final TextEditingController baseUrl;
  final TextEditingController apiKey;
  bool showKey = false;
  bool open;
  final List<ModelDraft> models;

  String summary(AppLocalizations l10n) {
    final parts = <String>[apiLabel(apiType), l10n.modelCount(models.length)];
    final url = baseUrl.text.trim();
    if (url.isNotEmpty) parts.add(url);
    return parts.join(' · ');
  }

  void dispose() {
    name.dispose();
    baseUrl.dispose();
    apiKey.dispose();
    for (final model in models) {
      model.dispose();
    }
  }
}

class McpDraft {
  McpDraft({
    String name = '',
    this.enabled = true,
    this.transport = 'stdio',
    this.rawTransport = '',
    this.transportTouched = false,
    String command = '',
    String args = '',
    String env = '',
    String url = '',
    String headers = '',
    this.open = false,
  }) : name = TextEditingController(text: name),
       command = TextEditingController(text: command),
       args = TextEditingController(text: args),
       env = TextEditingController(text: env),
       url = TextEditingController(text: url),
       headers = TextEditingController(text: headers);

  final TextEditingController name;
  final TextEditingController command;
  final TextEditingController args;
  final TextEditingController env;
  final TextEditingController url;
  final TextEditingController headers;
  bool enabled;
  String transport;

  /// The config's own transport name, kept when the picker does not know it.
  String rawTransport;
  bool transportTouched;
  bool open;

  String summary(AppLocalizations l10n) {
    final transport = this.transport == 'http' ? l10n.mcpHttp : l10n.mcpStdio;
    final detail = this.transport == 'http'
        ? url.text.trim()
        : command.text.trim();
    return [
      transport,
      if (!enabled) l10n.mcpDisabled,
      if (detail.isNotEmpty) detail,
    ].join(' · ');
  }

  void dispose() {
    name.dispose();
    command.dispose();
    args.dispose();
    env.dispose();
    url.dispose();
    headers.dispose();
  }
}

String apiLabel(String apiType) => _apiLabels[apiType] ?? apiType;

/// The chosen efforts in the domain's order; a level this build does not
/// know keeps its own place at the end.
List<String> orderedEfforts(Iterable<String> chosen, List<String> order) {
  final left = chosen.toSet();
  return [
    for (final level in order)
      if (left.remove(level)) level,
    ...left,
  ];
}

String defaultBaseUrl(String apiType) => apiType == 'anthropic_messages'
    ? 'https://api.anthropic.com'
    : 'https://api.openai.com/v1';

String tokenCount(int n) {
  final unit = n >= 1000000
      ? 1000000
      : n >= 1000
      ? 1000
      : 0;
  if (unit == 0) return '$n';
  final suffix = unit == 1000000 ? 'M' : 'k';
  final whole = n ~/ unit;
  final fraction = (n % unit) ~/ (unit ~/ 10);
  return fraction == 0 ? '$whole$suffix' : '$whole.$fraction$suffix';
}
