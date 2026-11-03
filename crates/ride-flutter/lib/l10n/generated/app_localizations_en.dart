// ignore: unused_import
import 'package:intl/intl.dart' as intl;

import 'app_localizations.dart';

// ignore_for_file: type=lint

/// The translations for English (`en`).
class AppLocalizationsEn extends AppLocalizations {
  AppLocalizationsEn([String locale = 'en']) : super(locale);

  @override
  String get switchDaemon => 'Switch daemon';

  @override
  String get startingRide => 'starting ride...';

  @override
  String get daemonStartFailed => 'The daemon could not start';

  @override
  String get errorDetails => 'Error details';

  @override
  String get copyErrorDetails => 'Copy details';

  @override
  String get errorDetailsCopied => 'Copied';

  @override
  String get errorDetailsHint =>
      'Include these details when reporting the problem.';

  @override
  String get failureDaemonRunning => 'The daemon is already running.';

  @override
  String get failureConfigParse => 'config.json could not be parsed.';

  @override
  String get failureConfigIo => 'config.json could not be read or written.';

  @override
  String get failureBind => 'The daemon could not bind its port.';

  @override
  String get failureTransport => 'The daemon could not be reached.';

  @override
  String failureApi(int status) {
    return 'The daemon refused the request (HTTP $status).';
  }

  @override
  String get failureStream => 'The connection to the daemon broke off.';

  @override
  String get failureCredential => 'The daemon could not authorize this client.';

  @override
  String get failureOther => 'The daemon reported a failure.';

  @override
  String get failureInvalid => 'The request was invalid.';

  @override
  String get failureAgentBusy => 'The agent is busy.';

  @override
  String get failureUnknownAgent => 'The agent does not exist.';

  @override
  String get failureUnknownStory => 'The story does not exist.';

  @override
  String get failureUnknownNarrator => 'The Narrator save does not exist.';

  @override
  String get failureUnknownCharacter => 'The character does not exist.';

  @override
  String get failureUnknownAsset => 'The asset does not exist.';

  @override
  String get failureCharacterNameTaken =>
      'That character name is already taken.';

  @override
  String get failureAgentNameTaken => 'That agent name is already taken.';

  @override
  String get failureUnknownModel => 'The model is not configured.';

  @override
  String get failureNoModel => 'The agent has no model.';

  @override
  String get failureUnknownRecord => 'The record does not exist.';

  @override
  String get failureUnknownQuestion =>
      'The question is not waiting for an answer.';

  @override
  String get failureUnknownCommand => 'The command does not exist.';

  @override
  String get failureUsage => 'The request could not be completed.';

  @override
  String get failureClosed => 'The workspace is closed.';

  @override
  String get retry => 'retry';

  @override
  String get messageNotSent => 'not sent';

  @override
  String get connectToDaemon => 'connect to a daemon';

  @override
  String hideSidebar(String shortcut) {
    return 'Hide the sidebar ($shortcut)';
  }

  @override
  String showSidebar(String shortcut) {
    return 'Show the sidebar ($shortcut)';
  }

  @override
  String get closeSidebar => 'Close the sidebar';

  @override
  String get openSidebar => 'Open the sidebar';

  @override
  String get newAgent => 'New agent';

  @override
  String get importBundleAction => 'Import…';

  @override
  String get stories => 'Stories';

  @override
  String get agents => 'Agents';

  @override
  String get settingsTitle => 'Settings';

  @override
  String get settingsExport => 'Export settings';

  @override
  String get settingsImport => 'Import settings';

  @override
  String get settingsSensitiveWarning =>
      'The exported file contains sensitive credentials, including API keys and MCP tokens. Store it securely and do not share it.';

  @override
  String get settingsImportConfirm =>
      'Importing replaces this daemon\'s models, media and MCP servers with the file\'s. Continue?';

  @override
  String get deleteStory => 'Delete Story';

  @override
  String deleteStoryTitle(String name) {
    return 'Delete $name?';
  }

  @override
  String get deleteStoryBody =>
      'The story, every save it holds, and their casts and conversations are removed. This cannot be undone.';

  @override
  String get waitingForAnswer => 'Waiting for an answer';

  @override
  String get deleteAgent => 'Delete agent';

  @override
  String deleteAgentTitle(String name) {
    return 'Delete $name?';
  }

  @override
  String get deleteAgentBody => 'The agent and its conversation are removed.';

  @override
  String get connectDaemonTitle => 'Connect to a daemon';

  @override
  String get daemonUrlLocalHint =>
      'Leave the URL empty to use this device\'s daemon.';

  @override
  String get daemonUrlInvalid => 'That is not a daemon address.';

  @override
  String get daemonSecretHint => 'secret (only when the daemon asks for one)';

  @override
  String get daemonLocal => 'This device';

  @override
  String get daemonNewConnection => 'New connection…';

  @override
  String get daemonTokenSaved => 'Token saved';

  @override
  String get cancel => 'cancel';

  @override
  String get connect => 'connect';

  @override
  String get delete => 'delete';

  @override
  String get close => 'close';

  @override
  String get slashCommands => 'Slash commands';

  @override
  String get helpCardHint =>
      'Enter sends, Shift+Enter starts a line. Up on an empty composer takes the newest of the inbox back.';

  @override
  String get storyStarted => 'Story started';

  @override
  String get storyContinued => 'Story continued';

  @override
  String get scriptUpdated => 'The script was updated';

  @override
  String get saySomethingToStart => 'Say something to start.';

  @override
  String get forkFrom => 'Fork from';

  @override
  String get rewindTo => 'Rewind to';

  @override
  String get thinking => 'Thinking';

  @override
  String elapsedTime(String value) {
    return '$value';
  }

  @override
  String get toolUnfinished => 'unfinished';

  @override
  String get toolFailed => 'failed';

  @override
  String get toolScriptUpdated => 'Script updated';

  @override
  String get toolScriptUpdating => 'Updating the script';

  @override
  String get toolStoryPublished => 'Story published';

  @override
  String get toolStoryPublishing => 'Publishing the Story';

  @override
  String get toolCastAdded => 'Character added';

  @override
  String get toolCastAdding => 'Adding a character';

  @override
  String get toolCastUpdated => 'Character updated';

  @override
  String get toolCastUpdating => 'Updating a character';

  @override
  String get toolCastRemoved => 'Character removed';

  @override
  String get toolCastRemoving => 'Removing a character';

  @override
  String get toolLogAdded => 'Development logged';

  @override
  String get toolLogAdding => 'Logging the development';

  @override
  String get toolLogsRead => 'Read the Story log';

  @override
  String get toolLogsReading => 'Reading the Story log';

  @override
  String get toolCastList => 'Read the cast';

  @override
  String get toolCastListing => 'Reading the cast';

  @override
  String get toolScriptRead => 'Read the script';

  @override
  String get toolScriptReading => 'Reading the script';

  @override
  String get toolInstructionsRead => 'Read instructions';

  @override
  String get toolInstructionsReading => 'Reading instructions';

  @override
  String get toolAnchorsList => 'Listed the anchors';

  @override
  String get toolAnchorsListing => 'Listing the anchors';

  @override
  String get toolAnchorsSet => 'Set an anchor';

  @override
  String get toolAnchorsSetting => 'Setting an anchor';

  @override
  String get toolAnchorsDelete => 'Deleted an anchor';

  @override
  String get toolAnchorsDeleting => 'Deleting an anchor';

  @override
  String get toolReferenceViewed => 'Viewed an image';

  @override
  String get toolReferenceViewing => 'Viewing an image';

  @override
  String get toolMediaRead => 'Read the media settings';

  @override
  String get toolMediaReading => 'Reading the media settings';

  @override
  String get toolMediaUpdated => 'Updated the media settings';

  @override
  String get toolPersonaUpdating => 'Updating persona';

  @override
  String get toolPersonaUpdated => 'Persona updated';

  @override
  String get toolPersonaReading => 'Reading persona';

  @override
  String get toolPersonaRead => 'Read persona';

  @override
  String get toolMemoryRead => 'Read memory';

  @override
  String get toolMemoryReading => 'Reading memory';

  @override
  String get toolMemoryUpdated => 'Memory updated';

  @override
  String get toolMemoryUpdating => 'Updating memory';

  @override
  String get toolMediaUpdating => 'Updating the media settings';

  @override
  String get toolSourcesRead => 'Read input sources';

  @override
  String get toolSourcesReading => 'Reading input sources';

  @override
  String get toolSourcesUpdated => 'Updated input sources';

  @override
  String get toolSourcesUpdating => 'Updating input sources';

  @override
  String get toolSourcesRemoved => 'Removed an input source';

  @override
  String get toolSourcesRemoving => 'Removing an input source';

  @override
  String get toolStoryArchived => 'Story archived';

  @override
  String get toolStoryArchiving => 'Archiving the Story';

  @override
  String get toolCommand => 'Ran a command';

  @override
  String get toolCommandRunning => 'Running a command';

  @override
  String get toolReadFile => 'Read a file';

  @override
  String get toolFileReading => 'Reading a file';

  @override
  String get toolWriteFile => 'Wrote a file';

  @override
  String get toolFileWriting => 'Writing a file';

  @override
  String get toolEditFile => 'Edited a file';

  @override
  String get toolFileEditing => 'Editing a file';

  @override
  String get toolSearchFiles => 'Searched files';

  @override
  String get toolFilesSearching => 'Searching files';

  @override
  String get toolWebSearch => 'Searched the web';

  @override
  String get toolWebSearching => 'Searching the web';

  @override
  String get toolReadWeb => 'Read a web page';

  @override
  String get toolWebReading => 'Reading a web page';

  @override
  String get toolAgent => 'Delegated to an agent';

  @override
  String get toolAgentDelegating => 'Delegating to an agent';

  @override
  String get toolAgentsListed => 'Read the agents';

  @override
  String get toolAgentsListing => 'Reading the agents';

  @override
  String toolReferenceImages(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count reference images',
      one: '1 reference image',
    );
    return '$_temp0';
  }

  @override
  String get toolArguments => 'Arguments';

  @override
  String get toolOutput => 'Output';

  @override
  String get toolStderr => 'Error output';

  @override
  String toolExitCode(int code) {
    return 'Exit code $code';
  }

  @override
  String toolTargetInLocation(String target, String location) {
    return '$target in $location';
  }

  @override
  String get toolTimedOut => 'Timed out';

  @override
  String get yesterday => 'Yesterday';

  @override
  String reportProgress(String name) {
    return '$name reported new progress';
  }

  @override
  String get interrupted => 'Interrupted';

  @override
  String get messagePlaceholder => 'Message…';

  @override
  String get attach => 'Attach';

  @override
  String get attachImage => 'Attach an image';

  @override
  String get selectModel => 'Select model';

  @override
  String get switchModel => 'Switch model';

  @override
  String get modelsLoading => 'Loading models…';

  @override
  String get loadingConversation => 'Loading the conversation';

  @override
  String get inSyncWithDaemon => 'In sync with the daemon';

  @override
  String get catchingUp => 'Catching up with the daemon';

  @override
  String get daemonOffline => 'Daemon offline';

  @override
  String get connectingToDaemon => 'Connecting to the daemon';

  @override
  String get noModelsHint =>
      'Add a provider and model in Settings before sending.';

  @override
  String get configureModels => 'Configure models';

  @override
  String get composerHint => 'Cmd/Ctrl+Enter sends, Enter for a new line';

  @override
  String get interrupt => 'Interrupt';

  @override
  String get send => 'Send';

  @override
  String get stop => 'Stop';

  @override
  String get storyArchived => 'Story archived by the agent';

  @override
  String get generateStory => 'Generate story';

  @override
  String get continueStory => 'Continue';

  @override
  String get filterModels => 'filter models';

  @override
  String get noModelsConfigured => 'No models configured';

  @override
  String get noMatchingModel => 'No matching model';

  @override
  String get thinkingEffort => 'Thinking effort';

  @override
  String get thinkingEffortDefault => 'Default';

  @override
  String get thinkingEffortDefaultHint => 'Follow the model\'s own default';

  @override
  String get thinkingEffortsHint =>
      'Levels this model accepts; leave all off to follow its default.';

  @override
  String get effortLow => 'Low';

  @override
  String get effortMedium => 'Medium';

  @override
  String get effortHigh => 'High';

  @override
  String get effortXHigh => 'Extra high';

  @override
  String get effortMax => 'Max';

  @override
  String get effortLowHint => 'Light thinking';

  @override
  String get effortMediumHint => 'Balanced thinking';

  @override
  String get effortHighHint => 'Deeper thinking';

  @override
  String get effortXHighHint => 'Extra-deep thinking';

  @override
  String get effortMaxHint => 'Deepest thinking';

  @override
  String inboxTitle(int count) {
    return 'Inbox ($count)';
  }

  @override
  String get inboxHint => '↑ in an empty composer takes the newest back';

  @override
  String inboxEarlier(int count) {
    return '… $count earlier';
  }

  @override
  String get newAgentBlurb =>
      'The first message makes the agent; its name is made for you.';

  @override
  String get newAgentPlaceholder => 'Type a message to start a new agent…';

  @override
  String get noModels => 'no models';

  @override
  String oneModelNamed(String name) {
    return '1 model: $name';
  }

  @override
  String manyModelsNamed(int count, String names) {
    return '$count models: $names';
  }

  @override
  String get unknownCommand => 'Unknown command. Type /help for the list.';

  @override
  String commandNeedsAgent(String name) {
    return '/$name needs an agent. Send a message to start one first.';
  }

  @override
  String reloadFailed(String error) {
    return '/reload failed: $error';
  }

  @override
  String reloadedConfig(String summary) {
    return 'reloaded config.json: $summary';
  }

  @override
  String agentStartFailed(String error) {
    return 'could not start the agent: $error';
  }

  @override
  String get agentUnnamed => 'the daemon did not name the agent';

  @override
  String get saveUnnamed => 'the daemon did not return a save';

  @override
  String get makeChoice => 'Make a choice';

  @override
  String get choiceSkipped => 'Skipped';

  @override
  String get choiceCancelled => 'Cancelled';

  @override
  String questionCount(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count questions',
      one: '1 question',
    );
    return '$_temp0';
  }

  @override
  String get sending => 'Sending…';

  @override
  String get answer => 'Answer';

  @override
  String get next => 'Next';

  @override
  String get back => 'Back';

  @override
  String get otherAnswer => 'Other answer…';

  @override
  String get saving => 'Saving…';

  @override
  String get save => 'Save';

  @override
  String get model => 'Model';

  @override
  String get referenceImages => 'Reference images';

  @override
  String get attachment => 'Attachment';

  @override
  String get preview => 'Preview';

  @override
  String get storyBlurb =>
      'The script lives here. Each save is a Narrator playing it, with its own cast and logs.';

  @override
  String get newSave => 'New save';

  @override
  String get newSaveBody => 'Choose the model this Narrator runs on.';

  @override
  String get saveBlurb =>
      'This save\'s cast and logs. The script stays with the Story.';

  @override
  String get continuePlaying => 'Continue playing';

  @override
  String get savesTab => 'Saves';

  @override
  String get savesHint => 'Right-click or long-press a save to delete it.';

  @override
  String get noSavesYet => 'No saves yet. Create one to start playing.';

  @override
  String get deleteSave => 'Delete save';

  @override
  String get deleteSaveTitle => 'Delete this save?';

  @override
  String get deleteSaveBody =>
      'Its cast, logs, and conversation are removed, and this cannot be undone. The Story and its script stay.';

  @override
  String get media => 'Media';

  @override
  String get mediaOn => 'Image generation is on';

  @override
  String get mediaOff => 'Image generation is off';

  @override
  String get mediaFlow => 'Media flow';

  @override
  String get storyDescription => 'Script & outline';

  @override
  String get notChosen => 'not chosen';

  @override
  String get storyProfile => 'Story profile';

  @override
  String get saveDetails => 'Save details';

  @override
  String get scriptTab => 'Script';

  @override
  String get castTab => 'Cast';

  @override
  String get logsTab => 'Logs';

  @override
  String get scriptFixedNote =>
      'The script is fixed when play begins. Write a new Story to change it.';

  @override
  String get noScriptYet => 'The script has not been written yet.';

  @override
  String get logs => 'Story log';

  @override
  String get allScopes => 'All';

  @override
  String get storyLogScope => 'Story';

  @override
  String get characterLogScope => 'Character';

  @override
  String get searchLogs => 'Search the log…';

  @override
  String get allKinds => 'All kinds';

  @override
  String get logKindChoice => 'Choice';

  @override
  String get logKindBeat => 'Beat';

  @override
  String get logKindFact => 'Fact';

  @override
  String get logKindState => 'State';

  @override
  String get logKindNote => 'Note';

  @override
  String get logSourceChoice => 'Recorded automatically';

  @override
  String get logSourceNarrator => 'Written by the Narrator';

  @override
  String get logSourceUser => 'Written by you';

  @override
  String get noLogsYet => 'No entries yet.';

  @override
  String get loadOlder => 'Load older';

  @override
  String get cast => 'Cast';

  @override
  String get castHint =>
      'The Narrator maintains this save\'s cast as the story unfolds. Put user-specified characters and images in the script and outline.';

  @override
  String get noCastYet => 'No characters yet.';

  @override
  String get edit => 'edit';

  @override
  String get characterProfile => 'Character Profile';

  @override
  String get characterDetails => 'Character details';

  @override
  String get avatar => 'Avatar';

  @override
  String get characterDetailsNote =>
      'The Narrator maintains this card as the story unfolds.';

  @override
  String get persona => 'Persona';

  @override
  String get noReferenceImages => 'No reference images.';

  @override
  String get agentSelf => 'Persona';

  @override
  String get agentSelfNote =>
      'The public profile, persona and long-term memories this agent maintains. Tools write them during conversation; this page only reads them.';

  @override
  String get noProfile => 'No public profile yet.';

  @override
  String get longTermMemory => 'Long-term memory';

  @override
  String get noMemories => 'No long-term memories yet.';

  @override
  String get noPersona => 'No persona written yet.';

  @override
  String get appearance => 'Appearance';

  @override
  String get appearanceDescription => 'Choose how Ride looks on this device.';

  @override
  String get colorTheme => 'Color theme';

  @override
  String get colorThemeDescription =>
      'Follow system appearance or lock to light or dark mode.';

  @override
  String get followSystem => 'System';

  @override
  String get themeLight => 'Light';

  @override
  String get themeDark => 'Dark';

  @override
  String get language => 'Language';

  @override
  String get languageDescription =>
      'Follow the system language or choose one for Ride.';

  @override
  String get languageEnglish => 'English';

  @override
  String get languageChinese => '中文';

  @override
  String get mediaSettingsDescription =>
      'Give agents a media generation flow they can use when you ask for images or other media.';

  @override
  String get mediaSettingsNote =>
      'Agents and Stories read this when you ask for media. It is the workspace\'s only media setting.';

  @override
  String get mediaFlowHint =>
      'Commands or endpoint, model, output path, and how to import the result…';

  @override
  String get mediaFlowRequired => 'Media generation needs a flow.';

  @override
  String get models => 'Models';

  @override
  String get modelsDescription =>
      'Configure model providers and the models agents in this workspace can run.';

  @override
  String get addProvider => '+ Add provider';

  @override
  String get loadingModelConfig => 'Loading model configuration…';

  @override
  String get noProviders => 'No model providers configured.';

  @override
  String get mcpServers => 'MCP servers';

  @override
  String get mcpDescription =>
      'Connect Model Context Protocol servers. Their tools join the tools of top-level agents after the config is saved.';

  @override
  String get addMcpServer => '+ Add server';

  @override
  String get noMcpServers => 'No MCP servers configured.';

  @override
  String get mcpServerName => 'Server name';

  @override
  String get mcpServerNameHint => 'e.g. filesystem';

  @override
  String get mcpTransport => 'Transport';

  @override
  String get mcpStdio => 'stdio (local process)';

  @override
  String get mcpHttp => 'HTTP (remote)';

  @override
  String get mcpCommand => 'Command';

  @override
  String get mcpCommandHint => 'e.g. npx';

  @override
  String get mcpArgs => 'Arguments';

  @override
  String get mcpArgsHint => 'One argument per line';

  @override
  String get mcpEnv => 'Environment';

  @override
  String get mcpEnvHint => 'One KEY=VALUE per line';

  @override
  String get mcpUrl => 'URL';

  @override
  String get mcpUrlHint => 'https://example.com/mcp';

  @override
  String get mcpHeaders => 'Headers';

  @override
  String get mcpHeadersHint => 'One Name: value per line';

  @override
  String get mcpEnabled => 'Enabled';

  @override
  String get mcpDisabled => 'disabled';

  @override
  String get toolMcp => 'MCP tool';

  @override
  String get toolMcpRunning => 'Calling MCP tool';

  @override
  String get untitledMcpServer => 'Untitled server';

  @override
  String get deleteMcpServer => 'Delete server';

  @override
  String get mcpServerNameRequired => 'Every MCP server must have a name.';

  @override
  String mcpServerNameDuplicate(String name) {
    return 'Duplicate MCP server name `$name`.';
  }

  @override
  String mcpCommandRequired(String name) {
    return 'MCP server `$name` needs a command.';
  }

  @override
  String mcpUrlRequired(String name) {
    return 'MCP server `$name` needs a URL.';
  }

  @override
  String mcpUrlScheme(String name) {
    return 'MCP server `$name` needs an http or https URL.';
  }

  @override
  String mcpBadLine(String name, String line) {
    return 'MCP server `$name` has a malformed line: `$line`.';
  }

  @override
  String mcpKeyDuplicate(String name, String key) {
    return 'MCP server `$name` repeats `$key`.';
  }

  @override
  String saveFailed(String error) {
    return 'Save failed: $error';
  }

  @override
  String loadFailed(String error) {
    return 'Failed to load config: $error';
  }

  @override
  String savedConfig(String summary) {
    return 'Saved config.json: $summary';
  }

  @override
  String get providerNameRequired => 'Every provider must have a name.';

  @override
  String providerNameDuplicate(String name) {
    return 'Duplicate provider name `$name`.';
  }

  @override
  String providerBaseUrlRequired(String name) {
    return 'Provider `$name` must have a Base URL.';
  }

  @override
  String modelNameRequired(String provider) {
    return 'Every model in provider `$provider` must have a name.';
  }

  @override
  String modelNameDuplicate(String name) {
    return 'Duplicate model name `$name`.';
  }

  @override
  String contextWindowField(String name) {
    return 'context window for `$name`';
  }

  @override
  String maxOutputField(String name) {
    return 'max output tokens for `$name`';
  }

  @override
  String invalidPositiveInteger(String field, String value) {
    return 'Invalid $field: `$value` (expected a positive integer).';
  }

  @override
  String invalidGreaterThanZero(String field) {
    return 'Invalid $field: must be greater than 0.';
  }

  @override
  String get untitledProvider => 'Untitled provider';

  @override
  String get deleteProvider => 'Delete provider';

  @override
  String modelsCount(int count) {
    return 'MODELS ($count)';
  }

  @override
  String get addModel => '+ Add model';

  @override
  String get noModelsInProvider => 'No models added to this provider yet.';

  @override
  String get untitledModel => 'Untitled model';

  @override
  String get deleteModel => 'Delete model';

  @override
  String get providerName => 'Provider name';

  @override
  String get providerNameHint => 'e.g. openai, anthropic';

  @override
  String get protocol => 'Protocol';

  @override
  String get baseUrl => 'Base URL';

  @override
  String get apiKey => 'API Key';

  @override
  String get authHeader => 'API Key Header';

  @override
  String get apiKeyPlaceholder => 'API key';

  @override
  String get hideApiKey => 'Hide API key';

  @override
  String get showApiKey => 'Show API key';

  @override
  String get modelName => 'Model name';

  @override
  String get modelNameHint => 'e.g. gpt-5.4, claude-sonnet-4-5';

  @override
  String get upstreamId => 'Upstream ID (optional)';

  @override
  String get upstreamIdHint => 'Defaults to model name';

  @override
  String get contextWindow => 'Context window';

  @override
  String get contextWindowHint => 'e.g. 200000';

  @override
  String get maxOutputTokens => 'Max output tokens';

  @override
  String get maxOutputHint => 'Default 8192';

  @override
  String get imageInput => 'Image input';

  @override
  String modelCount(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count models',
      one: '1 model',
    );
    return '$_temp0';
  }

  @override
  String ctxCount(String tokens) {
    return '$tokens ctx';
  }

  @override
  String outCount(String tokens) {
    return '$tokens out';
  }

  @override
  String get vision => 'vision';

  @override
  String get storyDecisions => 'Story decisions';

  @override
  String get rewindStory => 'Roll back to a decision';

  @override
  String get rewindStoryWarning =>
      'Rolling back discards what came after the chosen point, including its logs. This cannot be undone.';

  @override
  String get rewindStoryStart => 'Before the story began';

  @override
  String get rewindStoryStartNote =>
      'Clear the play session and start again from its first scene.';

  @override
  String get exportStory => 'Export story';

  @override
  String get exportAgent => 'Export agent';

  @override
  String get exportDone => 'Export complete';

  @override
  String get importDone => 'Import complete';

  @override
  String bundleSavedTo(String path) {
    return 'Saved to $path';
  }

  @override
  String get attachmentSave => 'Save attachment';

  @override
  String attachmentSavedTo(String path) {
    return 'Saved to $path';
  }

  @override
  String get attachmentDownloadFailed =>
      'The attachment could not be fetched from the daemon.';

  @override
  String importedStory(String name, int saves, int media) {
    return 'Imported story $name with $saves saves and $media media files.';
  }

  @override
  String importedAgent(String name, int agents, int media) {
    return 'Imported agent $name with $agents agents and $media media files.';
  }

  @override
  String bundleWarnings(String warnings) {
    return 'Warnings:\n$warnings';
  }

  @override
  String get storyAdvancing => 'Story moves on';

  @override
  String mediaFlowTooLong(int max) {
    return 'The media flow is at most $max characters';
  }

  @override
  String backgroundTasks(int count) {
    return 'Background tasks $count';
  }

  @override
  String get backgroundTasksTitle => 'Background tasks';

  @override
  String get backgroundTasksEmpty => 'No background tasks are running.';

  @override
  String get backToParentAgent => 'Back to parent agent';
}
