import 'package:fluent_ui/fluent_ui.dart';
import 'package:go_router/go_router.dart';

import '../app_state.dart';
import '../errors.dart';
import '../forms/form_page.dart';
import '../l10n/l10n.dart';
import '../theme.dart';
import '../ui/disclosure.dart';
import '../ui/effort.dart';
import '../ui/model_summary.dart';
import 'drafts.dart';
import 'segments.dart';
import 'settings_files.dart';

/// The Dioxus settings page: appearance, then the model providers and the
/// models they serve, edited as cards instead of raw JSON.
class SettingsPage extends StatefulWidget {
  const SettingsPage({super.key, required this.ride});

  final Ride ride;

  @override
  State<SettingsPage> createState() => _SettingsPageState();
}

class _SettingsPageState extends State<SettingsPage> {
  final _providers = <ProviderDraft>[];
  final _mcpServers = <McpDraft>[];
  final _mediaFlow = TextEditingController();
  bool _mediaEnabled = false;
  bool _loading = true;
  bool _loaded = false;
  bool _saving = false;
  String? _error;
  String? _notice;

  Ride get ride => widget.ride;

  @override
  void initState() {
    super.initState();
    _load();
  }

  @override
  void dispose() {
    _mediaFlow.dispose();
    for (final provider in _providers) {
      provider.dispose();
    }
    for (final server in _mcpServers) {
      server.dispose();
    }
    super.dispose();
  }

  Future<void> _load() async {
    try {
      final reply = await ride.send({'type': 'config'});
      final config = (reply['config'] as Map?) ?? const {};
      final providers = (config['providers'] as Map?) ?? const {};
      final media = (config['media'] as Map?) ?? const {};
      final mcp = (config['mcp'] as Map?) ?? const {};
      final servers = (mcp['servers'] as Map?) ?? const {};
      final mcpDrafts = <McpDraft>[];
      for (final entry in servers.entries) {
        final server = (entry.value as Map?) ?? const {};
        final args = (server['args'] as List?) ?? const [];
        final env = (server['env'] as Map?) ?? const {};
        final headers = (server['headers'] as Map?) ?? const {};
        mcpDrafts.add(
          McpDraft(
            name: '${entry.key}',
            enabled: server['enabled'] != false,
            rawTransport: '${server['transport'] ?? ''}',
            transport: '${server['transport']}' == 'http' ? 'http' : 'stdio',
            command: '${server['command'] ?? ''}',
            args: [for (final arg in args) '$arg'].join('\n'),
            env: [for (final pair in env.entries) '${pair.key}=${pair.value}']
                .join('\n'),
            url: '${server['url'] ?? ''}',
            headers: [
              for (final header in headers.entries)
                '${header.key}: ${header.value}',
            ].join('\n'),
          ),
        );
      }
      final drafts = <ProviderDraft>[];
      for (final entry in providers.entries) {
        final value = (entry.value as Map?) ?? const {};
        final modelEntries = (value['models'] as Map?) ?? const {};
        final models = <ModelDraft>[];
        for (final modelEntry in modelEntries.entries) {
          final model = (modelEntry.value as Map?) ?? const {};
          final input = (model['input'] as List?) ?? const [];
          final effort = (model['effort'] as List?) ?? const [];
          models.add(
            ModelDraft(
              name: '${modelEntry.key}',
              id: '${model['id'] ?? ''}',
              contextLength: '${model['context_length'] ?? ''}',
              maxOutputTokens: '${model['max_output_tokens'] ?? ''}',
              input: [for (final modality in input) '$modality'],
              efforts: {for (final level in effort) '$level'},
            ),
          );
        }
        drafts.add(
          ProviderDraft(
            name: '${entry.key}',
            rawApiType: '${value['apiType'] ?? ''}',
            apiType: '${value['apiType']}',
            authHeader: '${value['authHeader'] ?? ''}',
            baseUrl: '${value['base_url'] ?? ''}',
            apiKey: '${value['api_key'] ?? ''}',
            models: models,
          ),
        );
      }
      if (!mounted) {
        for (final provider in drafts) {
          provider.dispose();
        }
        for (final server in mcpDrafts) {
          server.dispose();
        }
        return;
      }
      setState(() {
        _providers
          ..clear()
          ..addAll(drafts);
        _mcpServers
          ..clear()
          ..addAll(mcpDrafts);
        _mediaEnabled = media['enabled'] == true;
        _mediaFlow.text = '${media['flow'] ?? ''}';
        _loading = false;
        _loaded = true;
        _error = null;
      });
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _loading = false;
        _error = context.l10n.loadFailed(errorText(context, e));
      });
    }
  }

  void _addProvider() {
    setState(() {
      _providers.add(
        ProviderDraft(
          apiType: ride.defaultApiType(),
          open: true,
          models: [ModelDraft(open: true)],
        ),
      );
      _error = null;
      _notice = null;
    });
  }

  void _deleteProvider(ProviderDraft provider) {
    setState(() => _providers.remove(provider));
    WidgetsBinding.instance.addPostFrameCallback((_) => provider.dispose());
  }

  void _addMcpServer() {
    setState(() {
      _mcpServers.add(McpDraft(open: true));
      _error = null;
      _notice = null;
    });
  }

  void _deleteMcpServer(McpDraft server) {
    setState(() => _mcpServers.remove(server));
    WidgetsBinding.instance.addPostFrameCallback((_) => server.dispose());
  }

  void _addModel(ProviderDraft provider) {
    setState(() => provider.models.add(ModelDraft(open: true)));
  }

  void _deleteModel(ProviderDraft provider, ModelDraft model) {
    setState(() => provider.models.remove(model));
    WidgetsBinding.instance.addPostFrameCallback((_) => model.dispose());
  }

  Future<void> _save() async {
    if (_saving || _loading || !_loaded) return;
    final Map<String, dynamic> config;
    try {
      config = _toConfig();
    } on FormatException catch (e) {
      setState(() {
        _error = e.message;
        _notice = null;
      });
      return;
    }
    final issue = _issueText(config);
    if (issue != null) {
      setState(() {
        _error = issue;
        _notice = null;
      });
      return;
    }
    setState(() {
      _saving = true;
      _error = null;
      _notice = null;
    });
    try {
      final reply = await ride.send({'type': 'save_config', 'config': config});
      if (!mounted) return;
      final models = (reply['models'] as List?) ?? const [];
      final l10n = context.l10n;
      setState(() {
        _saving = false;
        _notice = l10n.savedConfig(
          '${modelsSummary(l10n, models)} · '
          '${_mediaEnabled ? l10n.mediaOn : l10n.mediaOff}',
        );
      });
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _saving = false;
        _error = context.l10n.saveFailed(errorText(context, e));
      });
    }
  }

  Future<void> _exportSettings() async {
    if (_saving || _loading) return;
    await exportSettings(context, ride);
  }

  Future<void> _importSettings() async {
    if (await importSettings(context, ride) && mounted) {
      await _load();
    }
  }

  /// The first config issue the domain reports, in this screen's words.
  String? _issueText(Map<String, dynamic> config) {
    final issues = ride.configIssues(config);
    if (issues.isEmpty) return null;
    final issue = issues.first;
    final l10n = context.l10n;
    return switch ('${issue['code']}') {
      'provider_name_empty' => l10n.providerNameRequired,
      'provider_base_url_empty' => l10n.providerBaseUrlRequired(
        '${issue['provider'] ?? ''}',
      ),
      'model_name_empty' => l10n.modelNameRequired(
        '${issue['provider'] ?? ''}',
      ),
      'model_name_duplicate' => l10n.modelNameDuplicate(
        '${issue['model'] ?? ''}',
      ),
      'media_flow_required' => l10n.mediaFlowRequired,
      'media_flow_too_long' => l10n.mediaFlowTooLong(
        (issue['max'] as num?)?.toInt() ?? 0,
      ),
      'mcp_command_empty' => l10n.mcpCommandRequired(
        '${issue['server'] ?? ''}',
      ),
      'mcp_url_empty' => l10n.mcpUrlRequired('${issue['server'] ?? ''}'),
      'mcp_url_scheme' => l10n.mcpUrlScheme('${issue['server'] ?? ''}'),
      _ => l10n.failureOther,
    };
  }

  Map<String, dynamic> _toConfig() {
    final l10n = context.l10n;
    final providers = <String, dynamic>{};
    for (final provider in _providers) {
      final name = provider.name.text.trim();
      if (providers.containsKey(name)) {
        throw FormatException(l10n.providerNameDuplicate(name));
      }
      final baseUrl = provider.baseUrl.text.trim();
      final models = <String, dynamic>{};
      final modelNames = <String>{};
      for (final model in provider.models) {
        final modelName = model.name.text.trim();
        if (!modelNames.add(modelName)) {
          throw FormatException(l10n.modelNameDuplicate(modelName));
        }
        final upstream = model.id.text.trim();
        final contextWindow = _parseLimit(
          l10n,
          model.contextLength.text,
          l10n.contextWindowField(modelName),
        );
        final output = _parseLimit(
          l10n,
          model.maxOutputTokens.text,
          l10n.maxOutputField(modelName),
        );
        models[modelName] = {
          if (upstream.isNotEmpty && upstream != modelName) 'id': upstream,
          'context_length': ?contextWindow,
          'max_output_tokens': ?output,
          if (model.efforts.isNotEmpty)
            'effort': orderedEfforts(model.efforts, ride.efforts()),
          if (model.modalities.isNotEmpty) 'input': model.modalities,
        };
      }
      providers[name] = {
        'apiType': provider.apiTypeTouched || provider.rawApiType.isEmpty
            ? provider.apiType
            : provider.rawApiType,
        'base_url': baseUrl,
        'api_key': provider.apiKey.text.trim(),
        if (provider.authHeader.isNotEmpty) 'authHeader': provider.authHeader,
        'models': models,
      };
    }
    final flow = _mediaFlow.text.trim();
    final mcpServers = <String, dynamic>{};
    final mcpNames = <String>{};
    for (final server in _mcpServers) {
      final name = server.name.text.trim();
      if (name.isEmpty) {
        throw FormatException(l10n.mcpServerNameRequired);
      }
      if (!mcpNames.add(name)) {
        throw FormatException(l10n.mcpServerNameDuplicate(name));
      }
      final transport = server.transportTouched || server.rawTransport.isEmpty
          ? server.transport
          : server.rawTransport;
      if (server.transport == 'http') {
        final url = server.url.text.trim();
        final headers = _parsePairs(server.headers.text, ':', l10n, name);
        mcpServers[name] = {
          if (!server.enabled) 'enabled': false,
          'transport': transport,
          'url': url,
          if (headers.isNotEmpty) 'headers': headers,
        };
      } else {
        final command = server.command.text.trim();
        final args = [
          for (final line in server.args.text.split('\n'))
            if (line.trim().isNotEmpty) line.trim(),
        ];
        final env = _parsePairs(server.env.text, '=', l10n, name);
        mcpServers[name] = {
          if (!server.enabled) 'enabled': false,
          'transport': transport,
          'command': command,
          if (args.isNotEmpty) 'args': args,
          if (env.isNotEmpty) 'env': env,
        };
      }
    }
    return {
      'providers': providers,
      'media': {'enabled': _mediaEnabled, if (flow.isNotEmpty) 'flow': flow},
      'mcp': {'servers': mcpServers},
    };
  }

  Map<String, String> _parsePairs(
    String text,
    String separator,
    AppLocalizations l10n,
    String server,
  ) {
    final pairs = <String, String>{};
    for (final raw in text.split('\n')) {
      final line = raw.trim();
      if (line.isEmpty) continue;
      final at = line.indexOf(separator);
      if (at <= 0) throw FormatException(l10n.mcpBadLine(server, line));
      final key = line.substring(0, at).trim();
      final value = line.substring(at + separator.length).trim();
      if (key.isEmpty) throw FormatException(l10n.mcpBadLine(server, line));
      if (pairs.containsKey(key)) {
        throw FormatException(l10n.mcpKeyDuplicate(server, key));
      }
      pairs[key] = value;
    }
    return pairs;
  }

  int? _parseLimit(AppLocalizations l10n, String raw, String field) {
    final value = raw.trim();
    if (value.isEmpty) return null;
    final parsed = int.tryParse(value);
    if (parsed == null || parsed < 0 || parsed > 0xffffffff) {
      throw FormatException(l10n.invalidPositiveInteger(field, value));
    }
    if (parsed == 0) {
      throw FormatException(l10n.invalidGreaterThanZero(field));
    }
    return parsed;
  }

  @override
  Widget build(BuildContext context) {
    final busy = _loading || _saving;
    final l10n = context.l10n;
    return FormPage(
      title: l10n.settingsTitle,
      onBack: () => context.canPop() ? context.pop() : context.go('/'),
      actions: [
        settingsAction(
          tooltip: l10n.settingsImport,
          icon: FluentIcons.upload,
          onPressed: busy ? null : _importSettings,
        ),
        settingsAction(
          tooltip: l10n.settingsExport,
          icon: FluentIcons.download,
          onPressed: busy ? null : _exportSettings,
        ),
      ],
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          _appearance(context),
          const SizedBox(height: 24),
          _media(context),
          const SizedBox(height: 24),
          _models(context),
          const SizedBox(height: 24),
          _mcp(context),
          const SizedBox(height: 20),
          _saveBar(context),
        ],
      ),
    );
  }

  Widget _appearance(BuildContext context) {
    final l10n = context.l10n;
    final theme = FluentTheme.of(context);
    final narrow = MediaQuery.sizeOf(context).width < 600;
    Widget row(String title, String description, Widget control) {
      final text = Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            title,
            style: const TextStyle(fontSize: 14, fontWeight: FontWeight.w500),
          ),
          const SizedBox(height: 3),
          Text(
            description,
            style: TextStyle(
              fontSize: 12.5,
              color: theme.resources.textFillColorSecondary,
            ),
          ),
        ],
      );
      if (narrow) {
        return Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [text, const SizedBox(height: 12), control],
        );
      }
      return Row(
        children: [
          Expanded(child: text),
          const SizedBox(width: 16),
          control,
        ],
      );
    }

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        FormHeader(
          title: l10n.appearance,
          description: l10n.appearanceDescription,
        ),
        const SizedBox(height: 16),
        Card(
          margin: EdgeInsets.zero,
          padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 14),
          borderRadius: BorderRadius.circular(14),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              row(
                l10n.colorTheme,
                l10n.colorThemeDescription,
                ThemeSegment(ride: ride),
              ),
              const SizedBox(height: 14),
              lineDivider,
              const SizedBox(height: 14),
              row(
                l10n.language,
                l10n.languageDescription,
                LanguageSegment(ride: ride),
              ),
            ],
          ),
        ),
      ],
    );
  }

  /// The workspace's media generation, offered to every agent beside the
  /// workspace's models. Stories keep their own flow.
  Widget _media(BuildContext context) {
    final l10n = context.l10n;
    final theme = FluentTheme.of(context);
    final muted = theme.resources.textFillColorSecondary;
    final enabled = !_loading && !_saving;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        FormHeader(
          title: l10n.media,
          description: l10n.mediaSettingsDescription,
        ),
        const SizedBox(height: 16),
        Card(
          margin: EdgeInsets.zero,
          padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 14),
          borderRadius: BorderRadius.circular(14),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Row(
                children: [
                  SizedBox(
                    height: 32,
                    child: Align(
                      alignment: Alignment.centerLeft,
                      child: ToggleSwitch(
                        checked: _mediaEnabled,
                        onChanged: enabled
                            ? (value) => setState(() {
                                _mediaEnabled = value;
                                _error = null;
                                _notice = null;
                              })
                            : null,
                      ),
                    ),
                  ),
                  const SizedBox(width: 10),
                  Text(
                    _mediaEnabled ? l10n.mediaOn : l10n.mediaOff,
                    style: TextStyle(fontSize: 13, color: muted),
                  ),
                ],
              ),
              const SizedBox(height: 8),
              Text(
                l10n.mediaSettingsNote,
                style: TextStyle(fontSize: 12.5, height: 1.45, color: muted),
              ),
              const SizedBox(height: 14),
              FormEntry(
                label: l10n.mediaFlow,
                child: TextBox(
                  controller: _mediaFlow,
                  style: const TextStyle(fontSize: 13, height: 1.5),
                  placeholder: l10n.mediaFlowHint,
                  minLines: 6,
                  maxLines: 10,
                ),
              ),
            ],
          ),
        ),
      ],
    );
  }

  /// The form's one save action, under every section it writes.
  Widget _saveBar(BuildContext context) {
    final l10n = context.l10n;
    final enabled = _loaded && !_loading && !_saving;
    final banner = _error != null
        ? FormBanner(message: _error!)
        : _notice != null
        ? FormBanner(message: _notice!, kind: FormBannerKind.ok)
        : null;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (banner != null) ...[banner, const SizedBox(height: 12)],
        Align(
          alignment: Alignment.centerRight,
          child: FilledButton(
            onPressed: enabled ? _save : null,
            child: Text(_saving ? l10n.saving : l10n.save),
          ),
        ),
      ],
    );
  }

  Widget _models(BuildContext context) {
    final l10n = context.l10n;
    final enabled = !_loading && !_saving;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        FormHeader(
          title: l10n.models,
          description: l10n.modelsDescription,
          actions: [
            OutlinedButton(
              onPressed: enabled ? _addProvider : null,
              child: Text(l10n.addProvider),
            ),
          ],
        ),
        const SizedBox(height: 16),
        if (_loading)
          _SettingsEmpty(text: l10n.loadingModelConfig)
        else if (_providers.isEmpty)
          _SettingsEmpty(
            text: l10n.noProviders,
            action: OutlinedButton(
              onPressed: _addProvider,
              child: Text(l10n.addProvider),
            ),
          )
        else
          Column(
            children: [
              for (var i = 0; i < _providers.length; i++) ...[
                if (i > 0) const SizedBox(height: 12),
                _providerCard(_providers[i]),
              ],
            ],
          ),
      ],
    );
  }

  Widget _mcp(BuildContext context) {
    final l10n = context.l10n;
    final enabled = !_loading && !_saving;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        FormHeader(
          title: l10n.mcpServers,
          description: l10n.mcpDescription,
          actions: [
            OutlinedButton(
              onPressed: enabled ? _addMcpServer : null,
              child: Text(l10n.addMcpServer),
            ),
          ],
        ),
        const SizedBox(height: 16),
        if (_loading)
          _SettingsEmpty(text: l10n.loadingModelConfig)
        else if (_mcpServers.isEmpty)
          _SettingsEmpty(
            text: l10n.noMcpServers,
            action: OutlinedButton(
              onPressed: _addMcpServer,
              child: Text(l10n.addMcpServer),
            ),
          )
        else
          Column(
            children: [
              for (var i = 0; i < _mcpServers.length; i++) ...[
                if (i > 0) const SizedBox(height: 12),
                _mcpCard(_mcpServers[i]),
              ],
            ],
          ),
      ],
    );
  }

  Widget _mcpCard(McpDraft server) {
    final l10n = context.l10n;
    final theme = FluentTheme.of(context);
    final narrow = MediaQuery.sizeOf(context).width < 600;
    final named = server.name.text.trim().isNotEmpty;
    final name = named ? server.name.text.trim() : l10n.untitledMcpServer;
    return Card(
      key: ObjectKey(server),
      margin: EdgeInsets.zero,
      padding: EdgeInsets.zero,
      borderRadius: BorderRadius.circular(14),
      child: Disclosure(
        open: server.open,
        onToggle: () => setState(() => server.open = !server.open),
        chevron: ChevronSide.trailing,
        headerPadding: const EdgeInsets.symmetric(horizontal: 16, vertical: 12),
        bodyPadding: EdgeInsets.zero,
        header: [
          Expanded(
            child: Row(
              children: [
                Flexible(
                  flex: 2,
                  child: Text(
                    name,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      fontSize: 14.5,
                      fontWeight: named ? FontWeight.w600 : FontWeight.w400,
                      fontStyle: named ? FontStyle.normal : FontStyle.italic,
                      color: named
                          ? theme.resources.textFillColorPrimary
                          : theme.resources.textFillColorSecondary,
                    ),
                  ),
                ),
                const SizedBox(width: 10),
                Flexible(
                  flex: 3,
                  child: Text(
                    server.summary(l10n),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      fontSize: 12,
                      fontFamily: 'Consolas',
                      color: theme.resources.textFillColorSecondary,
                    ),
                  ),
                ),
              ],
            ),
          ),
          const SizedBox(width: 4),
          _deleteButton(
            tooltip: l10n.deleteMcpServer,
            onPressed: () => _deleteMcpServer(server),
          ),
        ],
        body: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            lineDivider,
            Padding(
              padding: const EdgeInsets.fromLTRB(16, 14, 16, 12),
              child: _mcpFields(server, narrow),
            ),
          ],
        ),
      ),
    );
  }

  Widget _mcpFields(McpDraft server, bool narrow) {
    final l10n = context.l10n;
    final name = FormEntry(
      label: l10n.mcpServerName,
      child: TextBox(
        controller: server.name,
        style: const TextStyle(fontSize: 13),
        placeholder: l10n.mcpServerNameHint,
        onChanged: (_) => setState(() {}),
      ),
    );
    final transport = FormEntry(
      label: l10n.mcpTransport,
      child: _mcpTransportPicker(server),
    );
    final enabled = FormEntry(
      label: l10n.mcpEnabled,
      child: SizedBox(
        height: 32,
        child: Align(
          alignment: Alignment.centerLeft,
          child: ToggleSwitch(
            checked: server.enabled,
            onChanged: (value) => setState(() => server.enabled = value),
          ),
        ),
      ),
    );
    final fields = <Widget>[];
    if (narrow) {
      fields.addAll([name, transport, enabled]);
    } else {
      fields.add(
        Row(
          crossAxisAlignment: CrossAxisAlignment.end,
          children: [
            Expanded(child: name),
            const SizedBox(width: 10),
            Expanded(child: transport),
            const SizedBox(width: 10),
            SizedBox(width: 94, child: enabled),
          ],
        ),
      );
    }
    if (server.transport == 'http') {
      fields.add(
        FormEntry(
          label: l10n.mcpUrl,
          child: TextBox(
            controller: server.url,
            style: const TextStyle(fontSize: 13),
            placeholder: l10n.mcpUrlHint,
            onChanged: (_) => setState(() {}),
          ),
        ),
      );
      fields.add(
        FormEntry(
          label: l10n.mcpHeaders,
          child: TextBox(
            controller: server.headers,
            minLines: 2,
            maxLines: 5,
            style: const TextStyle(fontSize: 12.5, fontFamily: 'Consolas'),
            placeholder: l10n.mcpHeadersHint,
            placeholderStyle: const TextStyle(fontSize: 12.5),
          ),
        ),
      );
    } else {
      fields.add(
        FormEntry(
          label: l10n.mcpCommand,
          child: TextBox(
            controller: server.command,
            style: const TextStyle(fontSize: 13),
            placeholder: l10n.mcpCommandHint,
            onChanged: (_) => setState(() {}),
          ),
        ),
      );
      fields.add(
        FormEntry(
          label: l10n.mcpArgs,
          child: TextBox(
            controller: server.args,
            minLines: 2,
            maxLines: 5,
            style: const TextStyle(fontSize: 12.5, fontFamily: 'Consolas'),
            placeholder: l10n.mcpArgsHint,
            placeholderStyle: const TextStyle(fontSize: 12.5),
          ),
        ),
      );
      fields.add(
        FormEntry(
          label: l10n.mcpEnv,
          child: TextBox(
            controller: server.env,
            minLines: 2,
            maxLines: 5,
            style: const TextStyle(fontSize: 12.5, fontFamily: 'Consolas'),
            placeholder: l10n.mcpEnvHint,
            placeholderStyle: const TextStyle(fontSize: 12.5),
          ),
        ),
      );
    }
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        for (var i = 0; i < fields.length; i++) ...[
          if (i > 0) const SizedBox(height: 14),
          fields[i],
        ],
      ],
    );
  }

  Widget _mcpTransportPicker(McpDraft server) {
    final l10n = context.l10n;
    return ComboBox<String>(
      value: server.transport,
      isExpanded: true,
      items: [
        ComboBoxItem(
          value: 'stdio',
          child: Text(l10n.mcpStdio, style: const TextStyle(fontSize: 13)),
        ),
        ComboBoxItem(
          value: 'http',
          child: Text(l10n.mcpHttp, style: const TextStyle(fontSize: 13)),
        ),
      ],
      onChanged: (value) {
        if (value != null) {
          setState(() {
            server.transport = value;
            server.transportTouched = true;
          });
        }
      },
    );
  }

  Widget _providerCard(ProviderDraft provider) {
    final l10n = context.l10n;
    final theme = FluentTheme.of(context);
    final narrow = MediaQuery.sizeOf(context).width < 600;
    final named = provider.name.text.trim().isNotEmpty;
    final name = named ? provider.name.text.trim() : l10n.untitledProvider;
    final summary = provider.summary(l10n);
    return Card(
      key: ObjectKey(provider),
      margin: EdgeInsets.zero,
      padding: EdgeInsets.zero,
      borderRadius: BorderRadius.circular(14),
      child: Disclosure(
        open: provider.open,
        onToggle: () => setState(() => provider.open = !provider.open),
        chevron: ChevronSide.trailing,
        headerPadding: const EdgeInsets.symmetric(horizontal: 16, vertical: 12),
        bodyPadding: EdgeInsets.zero,
        header: [
          Expanded(
            child: Row(
              children: [
                Flexible(
                  flex: 2,
                  child: Text(
                    name,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      fontSize: 14.5,
                      fontWeight: named ? FontWeight.w600 : FontWeight.w400,
                      fontStyle: named ? FontStyle.normal : FontStyle.italic,
                      color: named
                          ? theme.resources.textFillColorPrimary
                          : theme.resources.textFillColorSecondary,
                    ),
                  ),
                ),
                if (summary.isNotEmpty) ...[
                  const SizedBox(width: 10),
                  Flexible(
                    flex: 3,
                    child: Text(
                      summary,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        fontSize: 12,
                        fontFamily: 'Consolas',
                        color: theme.resources.textFillColorSecondary,
                      ),
                    ),
                  ),
                ],
              ],
            ),
          ),
          const SizedBox(width: 4),
          _deleteButton(
            tooltip: l10n.deleteProvider,
            onPressed: () => _deleteProvider(provider),
          ),
        ],
        body: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            lineDivider,
            Padding(
              padding: const EdgeInsets.fromLTRB(16, 14, 16, 12),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  _providerIdentity(provider, narrow),
                  const SizedBox(height: 14),
                  _providerEndpoint(provider, narrow),
                  const SizedBox(height: 14),
                  lineDivider,
                  const SizedBox(height: 10),
                  Row(
                    children: [
                      Expanded(
                        child: Text(
                          l10n.modelsCount(provider.models.length),
                          style: TextStyle(
                            fontSize: 11,
                            letterSpacing: 0.7,
                            color: theme.resources.textFillColorSecondary,
                          ),
                        ),
                      ),
                      SizedBox(
                        height: 28,
                        child: Button(
                          onPressed: () => _addModel(provider),
                          style: ghostButtonStyle(context),
                          child: Text(
                            l10n.addModel,
                            style: TextStyle(
                              fontSize: 12.5,
                              color: theme.resources.textFillColorSecondary,
                            ),
                          ),
                        ),
                      ),
                    ],
                  ),
                  const SizedBox(height: 10),
                  if (provider.models.isEmpty)
                    Padding(
                      padding: const EdgeInsets.symmetric(vertical: 4),
                      child: Text(
                        l10n.noModelsInProvider,
                        style: TextStyle(
                          fontSize: 12.5,
                          color: theme.resources.textFillColorSecondary,
                        ),
                      ),
                    )
                  else
                    Column(
                      children: [
                        for (var i = 0; i < provider.models.length; i++) ...[
                          if (i > 0) const SizedBox(height: 8),
                          _modelCard(provider, provider.models[i]),
                        ],
                      ],
                    ),
                ],
              ),
            ),
          ],
        ),
      ),
    );
  }

  Widget _modelCard(ProviderDraft provider, ModelDraft model) {
    final l10n = context.l10n;
    final theme = FluentTheme.of(context);
    final narrow = MediaQuery.sizeOf(context).width < 600;
    final named = model.name.text.trim().isNotEmpty;
    final name = named ? model.name.text.trim() : l10n.untitledModel;
    final summary = model.summary(l10n);
    return Card(
      key: ObjectKey(model),
      margin: EdgeInsets.zero,
      padding: EdgeInsets.zero,
      borderRadius: BorderRadius.circular(10),
      backgroundColor: theme.scaffoldBackgroundColor,
      child: Disclosure(
        open: model.open,
        onToggle: () => setState(() => model.open = !model.open),
        chevron: ChevronSide.trailing,
        headerPadding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
        bodyPadding: EdgeInsets.zero,
        header: [
          Expanded(
            child: Row(
              children: [
                Flexible(
                  flex: 2,
                  child: Text(
                    name,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      fontSize: 13.5,
                      fontWeight: named ? FontWeight.w500 : FontWeight.w400,
                      fontStyle: named ? FontStyle.normal : FontStyle.italic,
                      color: named
                          ? theme.resources.textFillColorPrimary
                          : theme.resources.textFillColorSecondary,
                    ),
                  ),
                ),
                if (summary.isNotEmpty) ...[
                  const SizedBox(width: 8),
                  Flexible(
                    flex: 3,
                    child: Text(
                      summary,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        fontSize: 11.5,
                        fontFamily: 'Consolas',
                        color: theme.resources.textFillColorSecondary,
                      ),
                    ),
                  ),
                ],
              ],
            ),
          ),
          const SizedBox(width: 4),
          _deleteButton(
            tooltip: l10n.deleteModel,
            onPressed: () => _deleteModel(provider, model),
          ),
        ],
        body: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            lineDivider,
            Padding(
              padding: const EdgeInsets.fromLTRB(12, 12, 12, 10),
              child: _modelFields(model, narrow),
            ),
          ],
        ),
      ),
    );
  }

  Widget _providerIdentity(ProviderDraft provider, bool narrow) {
    final l10n = context.l10n;
    final name = FormEntry(
      label: l10n.providerName,
      child: TextBox(
        controller: provider.name,
        style: const TextStyle(fontSize: 13),
        placeholder: l10n.providerNameHint,
        onChanged: (_) => setState(() {}),
      ),
    );
    final protocol = FormEntry(
      label: l10n.protocol,
      child: _protocolPicker(provider),
    );
    if (narrow) {
      return Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [name, const SizedBox(height: 14), protocol],
      );
    }
    return Row(
      crossAxisAlignment: CrossAxisAlignment.end,
      children: [
        Expanded(child: name),
        const SizedBox(width: 10),
        Expanded(child: protocol),
      ],
    );
  }

  Widget _providerEndpoint(ProviderDraft provider, bool narrow) {
    final l10n = context.l10n;
    final theme = FluentTheme.of(context);
    final baseUrl = FormEntry(
      label: l10n.baseUrl,
      child: TextBox(
        controller: provider.baseUrl,
        style: const TextStyle(fontSize: 13),
        placeholder: defaultBaseUrl(provider.apiType),
        onChanged: (_) => setState(() {}),
      ),
    );
    final apiKey = FormEntry(
      label: l10n.apiKey,
      child: Row(
        children: [
          Expanded(
            child: TextBox(
              controller: provider.apiKey,
              style: const TextStyle(fontSize: 13),
              placeholder: l10n.apiKeyPlaceholder,
              obscureText: !provider.showKey,
            ),
          ),
          const SizedBox(width: 4),
          Tooltip(
            message: provider.showKey ? l10n.hideApiKey : l10n.showApiKey,
            child: SizedBox(
              width: 26,
              height: 26,
              child: IconButton(
                icon: Icon(
                  provider.showKey ? FluentIcons.hide : FluentIcons.view,
                  size: 14,
                ),
                onPressed: () =>
                    setState(() => provider.showKey = !provider.showKey),
                style: ButtonStyle(
                  padding: const WidgetStatePropertyAll(EdgeInsets.zero),
                  foregroundColor: WidgetStatePropertyAll(
                    theme.resources.textFillColorSecondary,
                  ),
                ),
              ),
            ),
          ),
        ],
      ),
    );
    final anthropic = provider.apiType == 'anthropic_messages';
    final authHeader = FormEntry(
      label: l10n.authHeader,
      child: _authHeaderPicker(provider),
    );
    if (narrow) {
      return Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          baseUrl,
          const SizedBox(height: 14),
          apiKey,
          if (anthropic) ...[const SizedBox(height: 14), authHeader],
        ],
      );
    }
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Row(
          crossAxisAlignment: CrossAxisAlignment.end,
          children: [
            Expanded(child: baseUrl),
            const SizedBox(width: 10),
            Expanded(child: apiKey),
          ],
        ),
        if (anthropic) ...[const SizedBox(height: 14), authHeader],
      ],
    );
  }

  /// How an Anthropic endpoint reads its API key: the header its own API
  /// names, or the bearer token a gateway asks for instead. Absent from
  /// config is the header; the form keeps it that way.
  Widget _authHeaderPicker(ProviderDraft provider) {
    return ComboBox<String>(
      value: provider.authHeader.isEmpty ? 'x_api_key' : provider.authHeader,
      isExpanded: true,
      items: const [
        ComboBoxItem(
          value: 'x_api_key',
          child: Text('x-api-key', style: TextStyle(fontSize: 13)),
        ),
        ComboBoxItem(
          value: 'bearer',
          child: Text('Authorization: Bearer', style: TextStyle(fontSize: 13)),
        ),
      ],
      onChanged: (value) {
        if (value != null) {
          setState(
            () => provider.authHeader = value == 'x_api_key' ? '' : value,
          );
        }
      },
    );
  }

  Widget _modelFields(ModelDraft model, bool narrow) {
    final l10n = context.l10n;
    final name = FormEntry(
      label: l10n.modelName,
      child: TextBox(
        controller: model.name,
        style: const TextStyle(fontSize: 13),
        placeholder: l10n.modelNameHint,
        onChanged: (_) => setState(() {}),
      ),
    );
    final upstream = FormEntry(
      label: l10n.upstreamId,
      child: TextBox(
        controller: model.id,
        style: const TextStyle(fontSize: 13),
        placeholder: l10n.upstreamIdHint,
        onChanged: (_) => setState(() {}),
      ),
    );
    final contextWindow = FormEntry(
      label: l10n.contextWindow,
      child: TextBox(
        controller: model.contextLength,
        style: const TextStyle(fontSize: 13),
        placeholder: l10n.contextWindowHint,
        onChanged: (_) => setState(() {}),
      ),
    );
    final output = FormEntry(
      label: l10n.maxOutputTokens,
      child: TextBox(
        controller: model.maxOutputTokens,
        style: const TextStyle(fontSize: 13),
        placeholder: l10n.maxOutputHint,
        onChanged: (_) => setState(() {}),
      ),
    );
    final vision = FormEntry(
      label: l10n.imageInput,
      child: SizedBox(
        height: 32,
        child: Align(
          alignment: Alignment.centerLeft,
          child: ToggleSwitch(
            checked: model.seesImages,
            onChanged: (value) => setState(() => model.setSeesImages(value)),
          ),
        ),
      ),
    );
    final efforts = FormEntry(
      label: l10n.thinkingEffort,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Wrap(
            spacing: 14,
            runSpacing: 6,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              for (final level in widget.ride.efforts())
                Row(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    Checkbox(
                      checked: model.efforts.contains(level),
                      onChanged: (checked) => setState(() {
                        if (checked == true) {
                          model.efforts.add(level);
                        } else {
                          model.efforts.remove(level);
                        }
                      }),
                    ),
                    const SizedBox(width: 6),
                    Text(
                      effortLabel(context, level),
                      style: const TextStyle(fontSize: 13),
                    ),
                  ],
                ),
            ],
          ),
          const SizedBox(height: 4),
          Text(
            l10n.thinkingEffortsHint,
            style: TextStyle(
              fontSize: 11.5,
              color: FluentTheme.of(context).resources.textFillColorSecondary,
            ),
          ),
        ],
      ),
    );
    if (narrow) {
      return Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          name,
          const SizedBox(height: 14),
          upstream,
          const SizedBox(height: 14),
          contextWindow,
          const SizedBox(height: 14),
          output,
          const SizedBox(height: 14),
          vision,
          const SizedBox(height: 14),
          efforts,
        ],
      );
    }
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Row(
          crossAxisAlignment: CrossAxisAlignment.end,
          children: [
            Expanded(child: name),
            const SizedBox(width: 10),
            Expanded(child: upstream),
          ],
        ),
        const SizedBox(height: 10),
        Row(
          crossAxisAlignment: CrossAxisAlignment.end,
          children: [
            Expanded(child: contextWindow),
            const SizedBox(width: 10),
            Expanded(child: output),
            const SizedBox(width: 10),
            SizedBox(width: 94, child: vision),
          ],
        ),
        const SizedBox(height: 12),
        efforts,
      ],
    );
  }

  Widget _protocolPicker(ProviderDraft provider) {
    return ComboBox<String>(
      value: provider.apiType,
      isExpanded: true,
      items: [
        for (final apiType in ride.apiTypes())
          ComboBoxItem(
            value: apiType,
            child: Text(apiLabel(apiType), style: const TextStyle(fontSize: 13)),
          ),
      ],
      onChanged: (value) {
        if (value != null) {
          setState(() {
            provider.apiType = value;
            provider.apiTypeTouched = true;
          });
        }
      },
    );
  }

  Widget _deleteButton({
    required String tooltip,
    required VoidCallback onPressed,
  }) {
    final theme = FluentTheme.of(context);
    return Tooltip(
      message: tooltip,
      child: SizedBox(
        width: 26,
        height: 26,
        child: IconButton(
          icon: const Icon(FluentIcons.delete, size: 14),
          onPressed: onPressed,
          style: ButtonStyle(
            padding: const WidgetStatePropertyAll(EdgeInsets.zero),
            foregroundColor: WidgetStateProperty.resolveWith((states) {
              final hot =
                  states.contains(WidgetState.hovered) ||
                  states.contains(WidgetState.pressed);
              return hot
                  ? theme.resources.systemFillColorCritical
                  : theme.resources.textFillColorSecondary;
            }),
          ),
        ),
      ),
    );
  }
}

class _SettingsEmpty extends StatelessWidget {
  const _SettingsEmpty({required this.text, this.action});

  final String text;
  final Widget? action;

  @override
  Widget build(BuildContext context) {
    final theme = FluentTheme.of(context);
    return Card(
      margin: EdgeInsets.zero,
      padding: const EdgeInsets.symmetric(horizontal: 24, vertical: 36),
      borderRadius: BorderRadius.circular(14),
      child: Column(
        children: [
          Text(
            text,
            textAlign: TextAlign.center,
            style: TextStyle(
              fontSize: 13.5,
              color: theme.resources.textFillColorSecondary,
            ),
          ),
          if (action != null) ...[const SizedBox(height: 12), action!],
        ],
      ),
    );
  }
}
