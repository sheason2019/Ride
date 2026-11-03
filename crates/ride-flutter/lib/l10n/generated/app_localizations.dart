import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_localizations/flutter_localizations.dart';
import 'package:intl/intl.dart' as intl;

import 'app_localizations_en.dart';
import 'app_localizations_zh.dart';

// ignore_for_file: type=lint

/// Callers can lookup localized strings with an instance of AppLocalizations
/// returned by `AppLocalizations.of(context)`.
///
/// Applications need to include `AppLocalizations.delegate()` in their app's
/// `localizationDelegates` list, and the locales they support in the app's
/// `supportedLocales` list. For example:
///
/// ```dart
/// import 'generated/app_localizations.dart';
///
/// return MaterialApp(
///   localizationsDelegates: AppLocalizations.localizationsDelegates,
///   supportedLocales: AppLocalizations.supportedLocales,
///   home: MyApplicationHome(),
/// );
/// ```
///
/// ## Update pubspec.yaml
///
/// Please make sure to update your pubspec.yaml to include the following
/// packages:
///
/// ```yaml
/// dependencies:
///   # Internationalization support.
///   flutter_localizations:
///     sdk: flutter
///   intl: any # Use the pinned version from flutter_localizations
///
///   # Rest of dependencies
/// ```
///
/// ## iOS Applications
///
/// iOS applications define key application metadata, including supported
/// locales, in an Info.plist file that is built into the application bundle.
/// To configure the locales supported by your app, you’ll need to edit this
/// file.
///
/// First, open your project’s ios/Runner.xcworkspace Xcode workspace file.
/// Then, in the Project Navigator, open the Info.plist file under the Runner
/// project’s Runner folder.
///
/// Next, select the Information Property List item, select Add Item from the
/// Editor menu, then select Localizations from the pop-up menu.
///
/// Select and expand the newly-created Localizations item then, for each
/// locale your application supports, add a new item and select the locale
/// you wish to add from the pop-up menu in the Value field. This list should
/// be consistent with the languages listed in the AppLocalizations.supportedLocales
/// property.
abstract class AppLocalizations {
  AppLocalizations(String locale)
    : localeName = intl.Intl.canonicalizedLocale(locale.toString());

  final String localeName;

  static AppLocalizations of(BuildContext context) {
    return Localizations.of<AppLocalizations>(context, AppLocalizations)!;
  }

  static const LocalizationsDelegate<AppLocalizations> delegate =
      _AppLocalizationsDelegate();

  /// A list of this localizations delegate along with the default localizations
  /// delegates.
  ///
  /// Returns a list of localizations delegates containing this delegate along with
  /// GlobalMaterialLocalizations.delegate, GlobalCupertinoLocalizations.delegate,
  /// and GlobalWidgetsLocalizations.delegate.
  ///
  /// Additional delegates can be added by appending to this list in
  /// MaterialApp. This list does not have to be used at all if a custom list
  /// of delegates is preferred or required.
  static const List<LocalizationsDelegate<dynamic>> localizationsDelegates =
      <LocalizationsDelegate<dynamic>>[
        delegate,
        GlobalMaterialLocalizations.delegate,
        GlobalCupertinoLocalizations.delegate,
        GlobalWidgetsLocalizations.delegate,
      ];

  /// A list of this localizations delegate's supported locales.
  static const List<Locale> supportedLocales = <Locale>[
    Locale('en'),
    Locale('zh'),
  ];

  /// No description provided for @switchDaemon.
  ///
  /// In en, this message translates to:
  /// **'Switch daemon'**
  String get switchDaemon;

  /// No description provided for @startingRide.
  ///
  /// In en, this message translates to:
  /// **'starting ride...'**
  String get startingRide;

  /// No description provided for @daemonStartFailed.
  ///
  /// In en, this message translates to:
  /// **'The daemon could not start'**
  String get daemonStartFailed;

  /// No description provided for @errorDetails.
  ///
  /// In en, this message translates to:
  /// **'Error details'**
  String get errorDetails;

  /// No description provided for @copyErrorDetails.
  ///
  /// In en, this message translates to:
  /// **'Copy details'**
  String get copyErrorDetails;

  /// No description provided for @errorDetailsCopied.
  ///
  /// In en, this message translates to:
  /// **'Copied'**
  String get errorDetailsCopied;

  /// No description provided for @errorDetailsHint.
  ///
  /// In en, this message translates to:
  /// **'Include these details when reporting the problem.'**
  String get errorDetailsHint;

  /// No description provided for @failureDaemonRunning.
  ///
  /// In en, this message translates to:
  /// **'The daemon is already running.'**
  String get failureDaemonRunning;

  /// No description provided for @failureConfigParse.
  ///
  /// In en, this message translates to:
  /// **'config.json could not be parsed.'**
  String get failureConfigParse;

  /// No description provided for @failureConfigIo.
  ///
  /// In en, this message translates to:
  /// **'config.json could not be read or written.'**
  String get failureConfigIo;

  /// No description provided for @failureBind.
  ///
  /// In en, this message translates to:
  /// **'The daemon could not bind its port.'**
  String get failureBind;

  /// No description provided for @failureTransport.
  ///
  /// In en, this message translates to:
  /// **'The daemon could not be reached.'**
  String get failureTransport;

  /// No description provided for @failureApi.
  ///
  /// In en, this message translates to:
  /// **'The daemon refused the request (HTTP {status}).'**
  String failureApi(int status);

  /// No description provided for @failureStream.
  ///
  /// In en, this message translates to:
  /// **'The connection to the daemon broke off.'**
  String get failureStream;

  /// No description provided for @failureCredential.
  ///
  /// In en, this message translates to:
  /// **'The daemon could not authorize this client.'**
  String get failureCredential;

  /// No description provided for @failureOther.
  ///
  /// In en, this message translates to:
  /// **'The daemon reported a failure.'**
  String get failureOther;

  /// No description provided for @failureInvalid.
  ///
  /// In en, this message translates to:
  /// **'The request was invalid.'**
  String get failureInvalid;

  /// No description provided for @failureAgentBusy.
  ///
  /// In en, this message translates to:
  /// **'The agent is busy.'**
  String get failureAgentBusy;

  /// No description provided for @failureUnknownAgent.
  ///
  /// In en, this message translates to:
  /// **'The agent does not exist.'**
  String get failureUnknownAgent;

  /// No description provided for @failureUnknownStory.
  ///
  /// In en, this message translates to:
  /// **'The story does not exist.'**
  String get failureUnknownStory;

  /// No description provided for @failureUnknownNarrator.
  ///
  /// In en, this message translates to:
  /// **'The Narrator save does not exist.'**
  String get failureUnknownNarrator;

  /// No description provided for @failureUnknownCharacter.
  ///
  /// In en, this message translates to:
  /// **'The character does not exist.'**
  String get failureUnknownCharacter;

  /// No description provided for @failureUnknownAsset.
  ///
  /// In en, this message translates to:
  /// **'The asset does not exist.'**
  String get failureUnknownAsset;

  /// No description provided for @failureCharacterNameTaken.
  ///
  /// In en, this message translates to:
  /// **'That character name is already taken.'**
  String get failureCharacterNameTaken;

  /// No description provided for @failureAgentNameTaken.
  ///
  /// In en, this message translates to:
  /// **'That agent name is already taken.'**
  String get failureAgentNameTaken;

  /// No description provided for @failureUnknownModel.
  ///
  /// In en, this message translates to:
  /// **'The model is not configured.'**
  String get failureUnknownModel;

  /// No description provided for @failureNoModel.
  ///
  /// In en, this message translates to:
  /// **'The agent has no model.'**
  String get failureNoModel;

  /// No description provided for @failureUnknownRecord.
  ///
  /// In en, this message translates to:
  /// **'The record does not exist.'**
  String get failureUnknownRecord;

  /// No description provided for @failureUnknownQuestion.
  ///
  /// In en, this message translates to:
  /// **'The question is not waiting for an answer.'**
  String get failureUnknownQuestion;

  /// No description provided for @failureUnknownCommand.
  ///
  /// In en, this message translates to:
  /// **'The command does not exist.'**
  String get failureUnknownCommand;

  /// No description provided for @failureUsage.
  ///
  /// In en, this message translates to:
  /// **'The request could not be completed.'**
  String get failureUsage;

  /// No description provided for @failureClosed.
  ///
  /// In en, this message translates to:
  /// **'The workspace is closed.'**
  String get failureClosed;

  /// No description provided for @retry.
  ///
  /// In en, this message translates to:
  /// **'retry'**
  String get retry;

  /// No description provided for @messageNotSent.
  ///
  /// In en, this message translates to:
  /// **'not sent'**
  String get messageNotSent;

  /// No description provided for @connectToDaemon.
  ///
  /// In en, this message translates to:
  /// **'connect to a daemon'**
  String get connectToDaemon;

  /// No description provided for @hideSidebar.
  ///
  /// In en, this message translates to:
  /// **'Hide the sidebar ({shortcut})'**
  String hideSidebar(String shortcut);

  /// No description provided for @showSidebar.
  ///
  /// In en, this message translates to:
  /// **'Show the sidebar ({shortcut})'**
  String showSidebar(String shortcut);

  /// No description provided for @closeSidebar.
  ///
  /// In en, this message translates to:
  /// **'Close the sidebar'**
  String get closeSidebar;

  /// No description provided for @openSidebar.
  ///
  /// In en, this message translates to:
  /// **'Open the sidebar'**
  String get openSidebar;

  /// No description provided for @newAgent.
  ///
  /// In en, this message translates to:
  /// **'New agent'**
  String get newAgent;

  /// No description provided for @importBundleAction.
  ///
  /// In en, this message translates to:
  /// **'Import…'**
  String get importBundleAction;

  /// No description provided for @stories.
  ///
  /// In en, this message translates to:
  /// **'Stories'**
  String get stories;

  /// No description provided for @agents.
  ///
  /// In en, this message translates to:
  /// **'Agents'**
  String get agents;

  /// No description provided for @settingsTitle.
  ///
  /// In en, this message translates to:
  /// **'Settings'**
  String get settingsTitle;

  /// No description provided for @settingsExport.
  ///
  /// In en, this message translates to:
  /// **'Export settings'**
  String get settingsExport;

  /// No description provided for @settingsImport.
  ///
  /// In en, this message translates to:
  /// **'Import settings'**
  String get settingsImport;

  /// No description provided for @settingsSensitiveWarning.
  ///
  /// In en, this message translates to:
  /// **'The exported file contains sensitive credentials, including API keys and MCP tokens. Store it securely and do not share it.'**
  String get settingsSensitiveWarning;

  /// No description provided for @settingsImportConfirm.
  ///
  /// In en, this message translates to:
  /// **'Importing replaces this daemon\'s models, media and MCP servers with the file\'s. Continue?'**
  String get settingsImportConfirm;

  /// No description provided for @deleteStory.
  ///
  /// In en, this message translates to:
  /// **'Delete Story'**
  String get deleteStory;

  /// No description provided for @deleteStoryTitle.
  ///
  /// In en, this message translates to:
  /// **'Delete {name}?'**
  String deleteStoryTitle(String name);

  /// No description provided for @deleteStoryBody.
  ///
  /// In en, this message translates to:
  /// **'The story, every save it holds, and their casts and conversations are removed. This cannot be undone.'**
  String get deleteStoryBody;

  /// No description provided for @waitingForAnswer.
  ///
  /// In en, this message translates to:
  /// **'Waiting for an answer'**
  String get waitingForAnswer;

  /// No description provided for @deleteAgent.
  ///
  /// In en, this message translates to:
  /// **'Delete agent'**
  String get deleteAgent;

  /// No description provided for @deleteAgentTitle.
  ///
  /// In en, this message translates to:
  /// **'Delete {name}?'**
  String deleteAgentTitle(String name);

  /// No description provided for @deleteAgentBody.
  ///
  /// In en, this message translates to:
  /// **'The agent and its conversation are removed.'**
  String get deleteAgentBody;

  /// No description provided for @connectDaemonTitle.
  ///
  /// In en, this message translates to:
  /// **'Connect to a daemon'**
  String get connectDaemonTitle;

  /// No description provided for @daemonUrlLocalHint.
  ///
  /// In en, this message translates to:
  /// **'Leave the URL empty to use this device\'s daemon.'**
  String get daemonUrlLocalHint;

  /// No description provided for @daemonUrlInvalid.
  ///
  /// In en, this message translates to:
  /// **'That is not a daemon address.'**
  String get daemonUrlInvalid;

  /// No description provided for @daemonSecretHint.
  ///
  /// In en, this message translates to:
  /// **'secret (only when the daemon asks for one)'**
  String get daemonSecretHint;

  /// No description provided for @daemonLocal.
  ///
  /// In en, this message translates to:
  /// **'This device'**
  String get daemonLocal;

  /// No description provided for @daemonNewConnection.
  ///
  /// In en, this message translates to:
  /// **'New connection…'**
  String get daemonNewConnection;

  /// No description provided for @daemonTokenSaved.
  ///
  /// In en, this message translates to:
  /// **'Token saved'**
  String get daemonTokenSaved;

  /// No description provided for @cancel.
  ///
  /// In en, this message translates to:
  /// **'cancel'**
  String get cancel;

  /// No description provided for @connect.
  ///
  /// In en, this message translates to:
  /// **'connect'**
  String get connect;

  /// No description provided for @delete.
  ///
  /// In en, this message translates to:
  /// **'delete'**
  String get delete;

  /// No description provided for @close.
  ///
  /// In en, this message translates to:
  /// **'close'**
  String get close;

  /// No description provided for @slashCommands.
  ///
  /// In en, this message translates to:
  /// **'Slash commands'**
  String get slashCommands;

  /// No description provided for @helpCardHint.
  ///
  /// In en, this message translates to:
  /// **'Enter sends, Shift+Enter starts a line. Up on an empty composer takes the newest of the inbox back.'**
  String get helpCardHint;

  /// No description provided for @storyStarted.
  ///
  /// In en, this message translates to:
  /// **'Story started'**
  String get storyStarted;

  /// No description provided for @storyContinued.
  ///
  /// In en, this message translates to:
  /// **'Story continued'**
  String get storyContinued;

  /// No description provided for @scriptUpdated.
  ///
  /// In en, this message translates to:
  /// **'The script was updated'**
  String get scriptUpdated;

  /// No description provided for @saySomethingToStart.
  ///
  /// In en, this message translates to:
  /// **'Say something to start.'**
  String get saySomethingToStart;

  /// No description provided for @forkFrom.
  ///
  /// In en, this message translates to:
  /// **'Fork from'**
  String get forkFrom;

  /// No description provided for @rewindTo.
  ///
  /// In en, this message translates to:
  /// **'Rewind to'**
  String get rewindTo;

  /// No description provided for @thinking.
  ///
  /// In en, this message translates to:
  /// **'Thinking'**
  String get thinking;

  /// How long thinking or a tool call has taken, already in a unit chosen by the caller.
  ///
  /// In en, this message translates to:
  /// **'{value}'**
  String elapsedTime(String value);

  /// No description provided for @toolUnfinished.
  ///
  /// In en, this message translates to:
  /// **'unfinished'**
  String get toolUnfinished;

  /// No description provided for @toolFailed.
  ///
  /// In en, this message translates to:
  /// **'failed'**
  String get toolFailed;

  /// No description provided for @toolScriptUpdated.
  ///
  /// In en, this message translates to:
  /// **'Script updated'**
  String get toolScriptUpdated;

  /// No description provided for @toolScriptUpdating.
  ///
  /// In en, this message translates to:
  /// **'Updating the script'**
  String get toolScriptUpdating;

  /// No description provided for @toolStoryPublished.
  ///
  /// In en, this message translates to:
  /// **'Story published'**
  String get toolStoryPublished;

  /// No description provided for @toolStoryPublishing.
  ///
  /// In en, this message translates to:
  /// **'Publishing the Story'**
  String get toolStoryPublishing;

  /// No description provided for @toolCastAdded.
  ///
  /// In en, this message translates to:
  /// **'Character added'**
  String get toolCastAdded;

  /// No description provided for @toolCastAdding.
  ///
  /// In en, this message translates to:
  /// **'Adding a character'**
  String get toolCastAdding;

  /// No description provided for @toolCastUpdated.
  ///
  /// In en, this message translates to:
  /// **'Character updated'**
  String get toolCastUpdated;

  /// No description provided for @toolCastUpdating.
  ///
  /// In en, this message translates to:
  /// **'Updating a character'**
  String get toolCastUpdating;

  /// No description provided for @toolCastRemoved.
  ///
  /// In en, this message translates to:
  /// **'Character removed'**
  String get toolCastRemoved;

  /// No description provided for @toolCastRemoving.
  ///
  /// In en, this message translates to:
  /// **'Removing a character'**
  String get toolCastRemoving;

  /// No description provided for @toolLogAdded.
  ///
  /// In en, this message translates to:
  /// **'Development logged'**
  String get toolLogAdded;

  /// No description provided for @toolLogAdding.
  ///
  /// In en, this message translates to:
  /// **'Logging the development'**
  String get toolLogAdding;

  /// No description provided for @toolLogsRead.
  ///
  /// In en, this message translates to:
  /// **'Read the Story log'**
  String get toolLogsRead;

  /// No description provided for @toolLogsReading.
  ///
  /// In en, this message translates to:
  /// **'Reading the Story log'**
  String get toolLogsReading;

  /// No description provided for @toolCastList.
  ///
  /// In en, this message translates to:
  /// **'Read the cast'**
  String get toolCastList;

  /// No description provided for @toolCastListing.
  ///
  /// In en, this message translates to:
  /// **'Reading the cast'**
  String get toolCastListing;

  /// No description provided for @toolScriptRead.
  ///
  /// In en, this message translates to:
  /// **'Read the script'**
  String get toolScriptRead;

  /// No description provided for @toolScriptReading.
  ///
  /// In en, this message translates to:
  /// **'Reading the script'**
  String get toolScriptReading;

  /// No description provided for @toolInstructionsRead.
  ///
  /// In en, this message translates to:
  /// **'Read instructions'**
  String get toolInstructionsRead;

  /// No description provided for @toolInstructionsReading.
  ///
  /// In en, this message translates to:
  /// **'Reading instructions'**
  String get toolInstructionsReading;

  /// No description provided for @toolAnchorsList.
  ///
  /// In en, this message translates to:
  /// **'Listed the anchors'**
  String get toolAnchorsList;

  /// No description provided for @toolAnchorsListing.
  ///
  /// In en, this message translates to:
  /// **'Listing the anchors'**
  String get toolAnchorsListing;

  /// No description provided for @toolAnchorsSet.
  ///
  /// In en, this message translates to:
  /// **'Set an anchor'**
  String get toolAnchorsSet;

  /// No description provided for @toolAnchorsSetting.
  ///
  /// In en, this message translates to:
  /// **'Setting an anchor'**
  String get toolAnchorsSetting;

  /// No description provided for @toolAnchorsDelete.
  ///
  /// In en, this message translates to:
  /// **'Deleted an anchor'**
  String get toolAnchorsDelete;

  /// No description provided for @toolAnchorsDeleting.
  ///
  /// In en, this message translates to:
  /// **'Deleting an anchor'**
  String get toolAnchorsDeleting;

  /// No description provided for @toolReferenceViewed.
  ///
  /// In en, this message translates to:
  /// **'Viewed an image'**
  String get toolReferenceViewed;

  /// No description provided for @toolReferenceViewing.
  ///
  /// In en, this message translates to:
  /// **'Viewing an image'**
  String get toolReferenceViewing;

  /// No description provided for @toolMediaRead.
  ///
  /// In en, this message translates to:
  /// **'Read the media settings'**
  String get toolMediaRead;

  /// No description provided for @toolMediaReading.
  ///
  /// In en, this message translates to:
  /// **'Reading the media settings'**
  String get toolMediaReading;

  /// No description provided for @toolMediaUpdated.
  ///
  /// In en, this message translates to:
  /// **'Updated the media settings'**
  String get toolMediaUpdated;

  /// No description provided for @toolPersonaUpdating.
  ///
  /// In en, this message translates to:
  /// **'Updating persona'**
  String get toolPersonaUpdating;

  /// No description provided for @toolPersonaUpdated.
  ///
  /// In en, this message translates to:
  /// **'Persona updated'**
  String get toolPersonaUpdated;

  /// No description provided for @toolPersonaReading.
  ///
  /// In en, this message translates to:
  /// **'Reading persona'**
  String get toolPersonaReading;

  /// No description provided for @toolPersonaRead.
  ///
  /// In en, this message translates to:
  /// **'Read persona'**
  String get toolPersonaRead;

  /// No description provided for @toolMemoryRead.
  ///
  /// In en, this message translates to:
  /// **'Read memory'**
  String get toolMemoryRead;

  /// No description provided for @toolMemoryReading.
  ///
  /// In en, this message translates to:
  /// **'Reading memory'**
  String get toolMemoryReading;

  /// No description provided for @toolMemoryUpdated.
  ///
  /// In en, this message translates to:
  /// **'Memory updated'**
  String get toolMemoryUpdated;

  /// No description provided for @toolMemoryUpdating.
  ///
  /// In en, this message translates to:
  /// **'Updating memory'**
  String get toolMemoryUpdating;

  /// No description provided for @toolMediaUpdating.
  ///
  /// In en, this message translates to:
  /// **'Updating the media settings'**
  String get toolMediaUpdating;

  /// No description provided for @toolSourcesRead.
  ///
  /// In en, this message translates to:
  /// **'Read input sources'**
  String get toolSourcesRead;

  /// No description provided for @toolSourcesReading.
  ///
  /// In en, this message translates to:
  /// **'Reading input sources'**
  String get toolSourcesReading;

  /// No description provided for @toolSourcesUpdated.
  ///
  /// In en, this message translates to:
  /// **'Updated input sources'**
  String get toolSourcesUpdated;

  /// No description provided for @toolSourcesUpdating.
  ///
  /// In en, this message translates to:
  /// **'Updating input sources'**
  String get toolSourcesUpdating;

  /// No description provided for @toolSourcesRemoved.
  ///
  /// In en, this message translates to:
  /// **'Removed an input source'**
  String get toolSourcesRemoved;

  /// No description provided for @toolSourcesRemoving.
  ///
  /// In en, this message translates to:
  /// **'Removing an input source'**
  String get toolSourcesRemoving;

  /// No description provided for @toolStoryArchived.
  ///
  /// In en, this message translates to:
  /// **'Story archived'**
  String get toolStoryArchived;

  /// No description provided for @toolStoryArchiving.
  ///
  /// In en, this message translates to:
  /// **'Archiving the Story'**
  String get toolStoryArchiving;

  /// No description provided for @toolCommand.
  ///
  /// In en, this message translates to:
  /// **'Ran a command'**
  String get toolCommand;

  /// No description provided for @toolCommandRunning.
  ///
  /// In en, this message translates to:
  /// **'Running a command'**
  String get toolCommandRunning;

  /// No description provided for @toolReadFile.
  ///
  /// In en, this message translates to:
  /// **'Read a file'**
  String get toolReadFile;

  /// No description provided for @toolFileReading.
  ///
  /// In en, this message translates to:
  /// **'Reading a file'**
  String get toolFileReading;

  /// No description provided for @toolWriteFile.
  ///
  /// In en, this message translates to:
  /// **'Wrote a file'**
  String get toolWriteFile;

  /// No description provided for @toolFileWriting.
  ///
  /// In en, this message translates to:
  /// **'Writing a file'**
  String get toolFileWriting;

  /// No description provided for @toolEditFile.
  ///
  /// In en, this message translates to:
  /// **'Edited a file'**
  String get toolEditFile;

  /// No description provided for @toolFileEditing.
  ///
  /// In en, this message translates to:
  /// **'Editing a file'**
  String get toolFileEditing;

  /// No description provided for @toolSearchFiles.
  ///
  /// In en, this message translates to:
  /// **'Searched files'**
  String get toolSearchFiles;

  /// No description provided for @toolFilesSearching.
  ///
  /// In en, this message translates to:
  /// **'Searching files'**
  String get toolFilesSearching;

  /// No description provided for @toolWebSearch.
  ///
  /// In en, this message translates to:
  /// **'Searched the web'**
  String get toolWebSearch;

  /// No description provided for @toolWebSearching.
  ///
  /// In en, this message translates to:
  /// **'Searching the web'**
  String get toolWebSearching;

  /// No description provided for @toolReadWeb.
  ///
  /// In en, this message translates to:
  /// **'Read a web page'**
  String get toolReadWeb;

  /// No description provided for @toolWebReading.
  ///
  /// In en, this message translates to:
  /// **'Reading a web page'**
  String get toolWebReading;

  /// No description provided for @toolAgent.
  ///
  /// In en, this message translates to:
  /// **'Delegated to an agent'**
  String get toolAgent;

  /// No description provided for @toolAgentDelegating.
  ///
  /// In en, this message translates to:
  /// **'Delegating to an agent'**
  String get toolAgentDelegating;

  /// No description provided for @toolAgentsListed.
  ///
  /// In en, this message translates to:
  /// **'Read the agents'**
  String get toolAgentsListed;

  /// No description provided for @toolAgentsListing.
  ///
  /// In en, this message translates to:
  /// **'Reading the agents'**
  String get toolAgentsListing;

  /// No description provided for @toolReferenceImages.
  ///
  /// In en, this message translates to:
  /// **'{count, plural, =1{1 reference image} other{{count} reference images}}'**
  String toolReferenceImages(int count);

  /// No description provided for @toolArguments.
  ///
  /// In en, this message translates to:
  /// **'Arguments'**
  String get toolArguments;

  /// No description provided for @toolOutput.
  ///
  /// In en, this message translates to:
  /// **'Output'**
  String get toolOutput;

  /// No description provided for @toolStderr.
  ///
  /// In en, this message translates to:
  /// **'Error output'**
  String get toolStderr;

  /// No description provided for @toolExitCode.
  ///
  /// In en, this message translates to:
  /// **'Exit code {code}'**
  String toolExitCode(int code);

  /// No description provided for @toolTargetInLocation.
  ///
  /// In en, this message translates to:
  /// **'{target} in {location}'**
  String toolTargetInLocation(String target, String location);

  /// No description provided for @toolTimedOut.
  ///
  /// In en, this message translates to:
  /// **'Timed out'**
  String get toolTimedOut;

  /// No description provided for @yesterday.
  ///
  /// In en, this message translates to:
  /// **'Yesterday'**
  String get yesterday;

  /// No description provided for @reportProgress.
  ///
  /// In en, this message translates to:
  /// **'{name} reported new progress'**
  String reportProgress(String name);

  /// No description provided for @interrupted.
  ///
  /// In en, this message translates to:
  /// **'Interrupted'**
  String get interrupted;

  /// No description provided for @messagePlaceholder.
  ///
  /// In en, this message translates to:
  /// **'Message…'**
  String get messagePlaceholder;

  /// No description provided for @attach.
  ///
  /// In en, this message translates to:
  /// **'Attach'**
  String get attach;

  /// No description provided for @attachImage.
  ///
  /// In en, this message translates to:
  /// **'Attach an image'**
  String get attachImage;

  /// No description provided for @selectModel.
  ///
  /// In en, this message translates to:
  /// **'Select model'**
  String get selectModel;

  /// No description provided for @switchModel.
  ///
  /// In en, this message translates to:
  /// **'Switch model'**
  String get switchModel;

  /// No description provided for @modelsLoading.
  ///
  /// In en, this message translates to:
  /// **'Loading models…'**
  String get modelsLoading;

  /// No description provided for @loadingConversation.
  ///
  /// In en, this message translates to:
  /// **'Loading the conversation'**
  String get loadingConversation;

  /// No description provided for @inSyncWithDaemon.
  ///
  /// In en, this message translates to:
  /// **'In sync with the daemon'**
  String get inSyncWithDaemon;

  /// No description provided for @catchingUp.
  ///
  /// In en, this message translates to:
  /// **'Catching up with the daemon'**
  String get catchingUp;

  /// No description provided for @daemonOffline.
  ///
  /// In en, this message translates to:
  /// **'Daemon offline'**
  String get daemonOffline;

  /// No description provided for @connectingToDaemon.
  ///
  /// In en, this message translates to:
  /// **'Connecting to the daemon'**
  String get connectingToDaemon;

  /// No description provided for @noModelsHint.
  ///
  /// In en, this message translates to:
  /// **'Add a provider and model in Settings before sending.'**
  String get noModelsHint;

  /// No description provided for @configureModels.
  ///
  /// In en, this message translates to:
  /// **'Configure models'**
  String get configureModels;

  /// No description provided for @composerHint.
  ///
  /// In en, this message translates to:
  /// **'Cmd/Ctrl+Enter sends, Enter for a new line'**
  String get composerHint;

  /// No description provided for @interrupt.
  ///
  /// In en, this message translates to:
  /// **'Interrupt'**
  String get interrupt;

  /// No description provided for @send.
  ///
  /// In en, this message translates to:
  /// **'Send'**
  String get send;

  /// No description provided for @stop.
  ///
  /// In en, this message translates to:
  /// **'Stop'**
  String get stop;

  /// No description provided for @storyArchived.
  ///
  /// In en, this message translates to:
  /// **'Story archived by the agent'**
  String get storyArchived;

  /// No description provided for @generateStory.
  ///
  /// In en, this message translates to:
  /// **'Generate story'**
  String get generateStory;

  /// No description provided for @continueStory.
  ///
  /// In en, this message translates to:
  /// **'Continue'**
  String get continueStory;

  /// No description provided for @filterModels.
  ///
  /// In en, this message translates to:
  /// **'filter models'**
  String get filterModels;

  /// No description provided for @noModelsConfigured.
  ///
  /// In en, this message translates to:
  /// **'No models configured'**
  String get noModelsConfigured;

  /// No description provided for @noMatchingModel.
  ///
  /// In en, this message translates to:
  /// **'No matching model'**
  String get noMatchingModel;

  /// No description provided for @thinkingEffort.
  ///
  /// In en, this message translates to:
  /// **'Thinking effort'**
  String get thinkingEffort;

  /// No description provided for @thinkingEffortDefault.
  ///
  /// In en, this message translates to:
  /// **'Default'**
  String get thinkingEffortDefault;

  /// No description provided for @thinkingEffortDefaultHint.
  ///
  /// In en, this message translates to:
  /// **'Follow the model\'s own default'**
  String get thinkingEffortDefaultHint;

  /// No description provided for @thinkingEffortsHint.
  ///
  /// In en, this message translates to:
  /// **'Levels this model accepts; leave all off to follow its default.'**
  String get thinkingEffortsHint;

  /// No description provided for @effortLow.
  ///
  /// In en, this message translates to:
  /// **'Low'**
  String get effortLow;

  /// No description provided for @effortMedium.
  ///
  /// In en, this message translates to:
  /// **'Medium'**
  String get effortMedium;

  /// No description provided for @effortHigh.
  ///
  /// In en, this message translates to:
  /// **'High'**
  String get effortHigh;

  /// No description provided for @effortXHigh.
  ///
  /// In en, this message translates to:
  /// **'Extra high'**
  String get effortXHigh;

  /// No description provided for @effortMax.
  ///
  /// In en, this message translates to:
  /// **'Max'**
  String get effortMax;

  /// No description provided for @effortLowHint.
  ///
  /// In en, this message translates to:
  /// **'Light thinking'**
  String get effortLowHint;

  /// No description provided for @effortMediumHint.
  ///
  /// In en, this message translates to:
  /// **'Balanced thinking'**
  String get effortMediumHint;

  /// No description provided for @effortHighHint.
  ///
  /// In en, this message translates to:
  /// **'Deeper thinking'**
  String get effortHighHint;

  /// No description provided for @effortXHighHint.
  ///
  /// In en, this message translates to:
  /// **'Extra-deep thinking'**
  String get effortXHighHint;

  /// No description provided for @effortMaxHint.
  ///
  /// In en, this message translates to:
  /// **'Deepest thinking'**
  String get effortMaxHint;

  /// No description provided for @inboxTitle.
  ///
  /// In en, this message translates to:
  /// **'Inbox ({count})'**
  String inboxTitle(int count);

  /// No description provided for @inboxHint.
  ///
  /// In en, this message translates to:
  /// **'↑ in an empty composer takes the newest back'**
  String get inboxHint;

  /// No description provided for @inboxEarlier.
  ///
  /// In en, this message translates to:
  /// **'… {count} earlier'**
  String inboxEarlier(int count);

  /// No description provided for @newAgentBlurb.
  ///
  /// In en, this message translates to:
  /// **'The first message makes the agent; its name is made for you.'**
  String get newAgentBlurb;

  /// No description provided for @newAgentPlaceholder.
  ///
  /// In en, this message translates to:
  /// **'Type a message to start a new agent…'**
  String get newAgentPlaceholder;

  /// No description provided for @noModels.
  ///
  /// In en, this message translates to:
  /// **'no models'**
  String get noModels;

  /// No description provided for @oneModelNamed.
  ///
  /// In en, this message translates to:
  /// **'1 model: {name}'**
  String oneModelNamed(String name);

  /// No description provided for @manyModelsNamed.
  ///
  /// In en, this message translates to:
  /// **'{count} models: {names}'**
  String manyModelsNamed(int count, String names);

  /// No description provided for @unknownCommand.
  ///
  /// In en, this message translates to:
  /// **'Unknown command. Type /help for the list.'**
  String get unknownCommand;

  /// No description provided for @commandNeedsAgent.
  ///
  /// In en, this message translates to:
  /// **'/{name} needs an agent. Send a message to start one first.'**
  String commandNeedsAgent(String name);

  /// No description provided for @reloadFailed.
  ///
  /// In en, this message translates to:
  /// **'/reload failed: {error}'**
  String reloadFailed(String error);

  /// No description provided for @reloadedConfig.
  ///
  /// In en, this message translates to:
  /// **'reloaded config.json: {summary}'**
  String reloadedConfig(String summary);

  /// No description provided for @agentStartFailed.
  ///
  /// In en, this message translates to:
  /// **'could not start the agent: {error}'**
  String agentStartFailed(String error);

  /// No description provided for @agentUnnamed.
  ///
  /// In en, this message translates to:
  /// **'the daemon did not name the agent'**
  String get agentUnnamed;

  /// No description provided for @saveUnnamed.
  ///
  /// In en, this message translates to:
  /// **'the daemon did not return a save'**
  String get saveUnnamed;

  /// No description provided for @makeChoice.
  ///
  /// In en, this message translates to:
  /// **'Make a choice'**
  String get makeChoice;

  /// No description provided for @choiceSkipped.
  ///
  /// In en, this message translates to:
  /// **'Skipped'**
  String get choiceSkipped;

  /// No description provided for @choiceCancelled.
  ///
  /// In en, this message translates to:
  /// **'Cancelled'**
  String get choiceCancelled;

  /// No description provided for @questionCount.
  ///
  /// In en, this message translates to:
  /// **'{count, plural, =1{1 question} other{{count} questions}}'**
  String questionCount(int count);

  /// No description provided for @sending.
  ///
  /// In en, this message translates to:
  /// **'Sending…'**
  String get sending;

  /// No description provided for @answer.
  ///
  /// In en, this message translates to:
  /// **'Answer'**
  String get answer;

  /// No description provided for @next.
  ///
  /// In en, this message translates to:
  /// **'Next'**
  String get next;

  /// No description provided for @back.
  ///
  /// In en, this message translates to:
  /// **'Back'**
  String get back;

  /// No description provided for @otherAnswer.
  ///
  /// In en, this message translates to:
  /// **'Other answer…'**
  String get otherAnswer;

  /// No description provided for @saving.
  ///
  /// In en, this message translates to:
  /// **'Saving…'**
  String get saving;

  /// No description provided for @save.
  ///
  /// In en, this message translates to:
  /// **'Save'**
  String get save;

  /// No description provided for @model.
  ///
  /// In en, this message translates to:
  /// **'Model'**
  String get model;

  /// No description provided for @referenceImages.
  ///
  /// In en, this message translates to:
  /// **'Reference images'**
  String get referenceImages;

  /// No description provided for @attachment.
  ///
  /// In en, this message translates to:
  /// **'Attachment'**
  String get attachment;

  /// No description provided for @preview.
  ///
  /// In en, this message translates to:
  /// **'Preview'**
  String get preview;

  /// No description provided for @storyBlurb.
  ///
  /// In en, this message translates to:
  /// **'The script lives here. Each save is a Narrator playing it, with its own cast and logs.'**
  String get storyBlurb;

  /// No description provided for @newSave.
  ///
  /// In en, this message translates to:
  /// **'New save'**
  String get newSave;

  /// No description provided for @newSaveBody.
  ///
  /// In en, this message translates to:
  /// **'Choose the model this Narrator runs on.'**
  String get newSaveBody;

  /// No description provided for @saveBlurb.
  ///
  /// In en, this message translates to:
  /// **'This save\'s cast and logs. The script stays with the Story.'**
  String get saveBlurb;

  /// No description provided for @continuePlaying.
  ///
  /// In en, this message translates to:
  /// **'Continue playing'**
  String get continuePlaying;

  /// No description provided for @savesTab.
  ///
  /// In en, this message translates to:
  /// **'Saves'**
  String get savesTab;

  /// No description provided for @savesHint.
  ///
  /// In en, this message translates to:
  /// **'Right-click or long-press a save to delete it.'**
  String get savesHint;

  /// No description provided for @noSavesYet.
  ///
  /// In en, this message translates to:
  /// **'No saves yet. Create one to start playing.'**
  String get noSavesYet;

  /// No description provided for @deleteSave.
  ///
  /// In en, this message translates to:
  /// **'Delete save'**
  String get deleteSave;

  /// No description provided for @deleteSaveTitle.
  ///
  /// In en, this message translates to:
  /// **'Delete this save?'**
  String get deleteSaveTitle;

  /// No description provided for @deleteSaveBody.
  ///
  /// In en, this message translates to:
  /// **'Its cast, logs, and conversation are removed, and this cannot be undone. The Story and its script stay.'**
  String get deleteSaveBody;

  /// No description provided for @media.
  ///
  /// In en, this message translates to:
  /// **'Media'**
  String get media;

  /// No description provided for @mediaOn.
  ///
  /// In en, this message translates to:
  /// **'Image generation is on'**
  String get mediaOn;

  /// No description provided for @mediaOff.
  ///
  /// In en, this message translates to:
  /// **'Image generation is off'**
  String get mediaOff;

  /// No description provided for @mediaFlow.
  ///
  /// In en, this message translates to:
  /// **'Media flow'**
  String get mediaFlow;

  /// No description provided for @storyDescription.
  ///
  /// In en, this message translates to:
  /// **'Script & outline'**
  String get storyDescription;

  /// No description provided for @notChosen.
  ///
  /// In en, this message translates to:
  /// **'not chosen'**
  String get notChosen;

  /// No description provided for @storyProfile.
  ///
  /// In en, this message translates to:
  /// **'Story profile'**
  String get storyProfile;

  /// No description provided for @saveDetails.
  ///
  /// In en, this message translates to:
  /// **'Save details'**
  String get saveDetails;

  /// No description provided for @scriptTab.
  ///
  /// In en, this message translates to:
  /// **'Script'**
  String get scriptTab;

  /// No description provided for @castTab.
  ///
  /// In en, this message translates to:
  /// **'Cast'**
  String get castTab;

  /// No description provided for @logsTab.
  ///
  /// In en, this message translates to:
  /// **'Logs'**
  String get logsTab;

  /// No description provided for @scriptFixedNote.
  ///
  /// In en, this message translates to:
  /// **'The script is fixed when play begins. Write a new Story to change it.'**
  String get scriptFixedNote;

  /// No description provided for @noScriptYet.
  ///
  /// In en, this message translates to:
  /// **'The script has not been written yet.'**
  String get noScriptYet;

  /// No description provided for @logs.
  ///
  /// In en, this message translates to:
  /// **'Story log'**
  String get logs;

  /// No description provided for @allScopes.
  ///
  /// In en, this message translates to:
  /// **'All'**
  String get allScopes;

  /// No description provided for @storyLogScope.
  ///
  /// In en, this message translates to:
  /// **'Story'**
  String get storyLogScope;

  /// No description provided for @characterLogScope.
  ///
  /// In en, this message translates to:
  /// **'Character'**
  String get characterLogScope;

  /// No description provided for @searchLogs.
  ///
  /// In en, this message translates to:
  /// **'Search the log…'**
  String get searchLogs;

  /// No description provided for @allKinds.
  ///
  /// In en, this message translates to:
  /// **'All kinds'**
  String get allKinds;

  /// No description provided for @logKindChoice.
  ///
  /// In en, this message translates to:
  /// **'Choice'**
  String get logKindChoice;

  /// No description provided for @logKindBeat.
  ///
  /// In en, this message translates to:
  /// **'Beat'**
  String get logKindBeat;

  /// No description provided for @logKindFact.
  ///
  /// In en, this message translates to:
  /// **'Fact'**
  String get logKindFact;

  /// No description provided for @logKindState.
  ///
  /// In en, this message translates to:
  /// **'State'**
  String get logKindState;

  /// No description provided for @logKindNote.
  ///
  /// In en, this message translates to:
  /// **'Note'**
  String get logKindNote;

  /// No description provided for @logSourceChoice.
  ///
  /// In en, this message translates to:
  /// **'Recorded automatically'**
  String get logSourceChoice;

  /// No description provided for @logSourceNarrator.
  ///
  /// In en, this message translates to:
  /// **'Written by the Narrator'**
  String get logSourceNarrator;

  /// No description provided for @logSourceUser.
  ///
  /// In en, this message translates to:
  /// **'Written by you'**
  String get logSourceUser;

  /// No description provided for @noLogsYet.
  ///
  /// In en, this message translates to:
  /// **'No entries yet.'**
  String get noLogsYet;

  /// No description provided for @loadOlder.
  ///
  /// In en, this message translates to:
  /// **'Load older'**
  String get loadOlder;

  /// No description provided for @cast.
  ///
  /// In en, this message translates to:
  /// **'Cast'**
  String get cast;

  /// No description provided for @castHint.
  ///
  /// In en, this message translates to:
  /// **'The Narrator maintains this save\'s cast as the story unfolds. Put user-specified characters and images in the script and outline.'**
  String get castHint;

  /// No description provided for @noCastYet.
  ///
  /// In en, this message translates to:
  /// **'No characters yet.'**
  String get noCastYet;

  /// No description provided for @edit.
  ///
  /// In en, this message translates to:
  /// **'edit'**
  String get edit;

  /// No description provided for @characterProfile.
  ///
  /// In en, this message translates to:
  /// **'Character Profile'**
  String get characterProfile;

  /// No description provided for @characterDetails.
  ///
  /// In en, this message translates to:
  /// **'Character details'**
  String get characterDetails;

  /// No description provided for @avatar.
  ///
  /// In en, this message translates to:
  /// **'Avatar'**
  String get avatar;

  /// No description provided for @characterDetailsNote.
  ///
  /// In en, this message translates to:
  /// **'The Narrator maintains this card as the story unfolds.'**
  String get characterDetailsNote;

  /// No description provided for @persona.
  ///
  /// In en, this message translates to:
  /// **'Persona'**
  String get persona;

  /// No description provided for @noReferenceImages.
  ///
  /// In en, this message translates to:
  /// **'No reference images.'**
  String get noReferenceImages;

  /// No description provided for @agentSelf.
  ///
  /// In en, this message translates to:
  /// **'Persona'**
  String get agentSelf;

  /// No description provided for @agentSelfNote.
  ///
  /// In en, this message translates to:
  /// **'The public profile, persona and long-term memories this agent maintains. Tools write them during conversation; this page only reads them.'**
  String get agentSelfNote;

  /// No description provided for @noProfile.
  ///
  /// In en, this message translates to:
  /// **'No public profile yet.'**
  String get noProfile;

  /// No description provided for @longTermMemory.
  ///
  /// In en, this message translates to:
  /// **'Long-term memory'**
  String get longTermMemory;

  /// No description provided for @noMemories.
  ///
  /// In en, this message translates to:
  /// **'No long-term memories yet.'**
  String get noMemories;

  /// No description provided for @noPersona.
  ///
  /// In en, this message translates to:
  /// **'No persona written yet.'**
  String get noPersona;

  /// No description provided for @appearance.
  ///
  /// In en, this message translates to:
  /// **'Appearance'**
  String get appearance;

  /// No description provided for @appearanceDescription.
  ///
  /// In en, this message translates to:
  /// **'Choose how Ride looks on this device.'**
  String get appearanceDescription;

  /// No description provided for @colorTheme.
  ///
  /// In en, this message translates to:
  /// **'Color theme'**
  String get colorTheme;

  /// No description provided for @colorThemeDescription.
  ///
  /// In en, this message translates to:
  /// **'Follow system appearance or lock to light or dark mode.'**
  String get colorThemeDescription;

  /// No description provided for @followSystem.
  ///
  /// In en, this message translates to:
  /// **'System'**
  String get followSystem;

  /// No description provided for @themeLight.
  ///
  /// In en, this message translates to:
  /// **'Light'**
  String get themeLight;

  /// No description provided for @themeDark.
  ///
  /// In en, this message translates to:
  /// **'Dark'**
  String get themeDark;

  /// No description provided for @language.
  ///
  /// In en, this message translates to:
  /// **'Language'**
  String get language;

  /// No description provided for @languageDescription.
  ///
  /// In en, this message translates to:
  /// **'Follow the system language or choose one for Ride.'**
  String get languageDescription;

  /// No description provided for @languageEnglish.
  ///
  /// In en, this message translates to:
  /// **'English'**
  String get languageEnglish;

  /// No description provided for @languageChinese.
  ///
  /// In en, this message translates to:
  /// **'中文'**
  String get languageChinese;

  /// No description provided for @mediaSettingsDescription.
  ///
  /// In en, this message translates to:
  /// **'Give agents a media generation flow they can use when you ask for images or other media.'**
  String get mediaSettingsDescription;

  /// No description provided for @mediaSettingsNote.
  ///
  /// In en, this message translates to:
  /// **'Agents and Stories read this when you ask for media. It is the workspace\'s only media setting.'**
  String get mediaSettingsNote;

  /// No description provided for @mediaFlowHint.
  ///
  /// In en, this message translates to:
  /// **'Commands or endpoint, model, output path, and how to import the result…'**
  String get mediaFlowHint;

  /// No description provided for @mediaFlowRequired.
  ///
  /// In en, this message translates to:
  /// **'Media generation needs a flow.'**
  String get mediaFlowRequired;

  /// No description provided for @models.
  ///
  /// In en, this message translates to:
  /// **'Models'**
  String get models;

  /// No description provided for @modelsDescription.
  ///
  /// In en, this message translates to:
  /// **'Configure model providers and the models agents in this workspace can run.'**
  String get modelsDescription;

  /// No description provided for @addProvider.
  ///
  /// In en, this message translates to:
  /// **'+ Add provider'**
  String get addProvider;

  /// No description provided for @loadingModelConfig.
  ///
  /// In en, this message translates to:
  /// **'Loading model configuration…'**
  String get loadingModelConfig;

  /// No description provided for @noProviders.
  ///
  /// In en, this message translates to:
  /// **'No model providers configured.'**
  String get noProviders;

  /// No description provided for @mcpServers.
  ///
  /// In en, this message translates to:
  /// **'MCP servers'**
  String get mcpServers;

  /// No description provided for @mcpDescription.
  ///
  /// In en, this message translates to:
  /// **'Connect Model Context Protocol servers. Their tools join the tools of top-level agents after the config is saved.'**
  String get mcpDescription;

  /// No description provided for @addMcpServer.
  ///
  /// In en, this message translates to:
  /// **'+ Add server'**
  String get addMcpServer;

  /// No description provided for @noMcpServers.
  ///
  /// In en, this message translates to:
  /// **'No MCP servers configured.'**
  String get noMcpServers;

  /// No description provided for @mcpServerName.
  ///
  /// In en, this message translates to:
  /// **'Server name'**
  String get mcpServerName;

  /// No description provided for @mcpServerNameHint.
  ///
  /// In en, this message translates to:
  /// **'e.g. filesystem'**
  String get mcpServerNameHint;

  /// No description provided for @mcpTransport.
  ///
  /// In en, this message translates to:
  /// **'Transport'**
  String get mcpTransport;

  /// No description provided for @mcpStdio.
  ///
  /// In en, this message translates to:
  /// **'stdio (local process)'**
  String get mcpStdio;

  /// No description provided for @mcpHttp.
  ///
  /// In en, this message translates to:
  /// **'HTTP (remote)'**
  String get mcpHttp;

  /// No description provided for @mcpCommand.
  ///
  /// In en, this message translates to:
  /// **'Command'**
  String get mcpCommand;

  /// No description provided for @mcpCommandHint.
  ///
  /// In en, this message translates to:
  /// **'e.g. npx'**
  String get mcpCommandHint;

  /// No description provided for @mcpArgs.
  ///
  /// In en, this message translates to:
  /// **'Arguments'**
  String get mcpArgs;

  /// No description provided for @mcpArgsHint.
  ///
  /// In en, this message translates to:
  /// **'One argument per line'**
  String get mcpArgsHint;

  /// No description provided for @mcpEnv.
  ///
  /// In en, this message translates to:
  /// **'Environment'**
  String get mcpEnv;

  /// No description provided for @mcpEnvHint.
  ///
  /// In en, this message translates to:
  /// **'One KEY=VALUE per line'**
  String get mcpEnvHint;

  /// No description provided for @mcpUrl.
  ///
  /// In en, this message translates to:
  /// **'URL'**
  String get mcpUrl;

  /// No description provided for @mcpUrlHint.
  ///
  /// In en, this message translates to:
  /// **'https://example.com/mcp'**
  String get mcpUrlHint;

  /// No description provided for @mcpHeaders.
  ///
  /// In en, this message translates to:
  /// **'Headers'**
  String get mcpHeaders;

  /// No description provided for @mcpHeadersHint.
  ///
  /// In en, this message translates to:
  /// **'One Name: value per line'**
  String get mcpHeadersHint;

  /// No description provided for @mcpEnabled.
  ///
  /// In en, this message translates to:
  /// **'Enabled'**
  String get mcpEnabled;

  /// No description provided for @mcpDisabled.
  ///
  /// In en, this message translates to:
  /// **'disabled'**
  String get mcpDisabled;

  /// No description provided for @toolMcp.
  ///
  /// In en, this message translates to:
  /// **'MCP tool'**
  String get toolMcp;

  /// No description provided for @toolMcpRunning.
  ///
  /// In en, this message translates to:
  /// **'Calling MCP tool'**
  String get toolMcpRunning;

  /// No description provided for @untitledMcpServer.
  ///
  /// In en, this message translates to:
  /// **'Untitled server'**
  String get untitledMcpServer;

  /// No description provided for @deleteMcpServer.
  ///
  /// In en, this message translates to:
  /// **'Delete server'**
  String get deleteMcpServer;

  /// No description provided for @mcpServerNameRequired.
  ///
  /// In en, this message translates to:
  /// **'Every MCP server must have a name.'**
  String get mcpServerNameRequired;

  /// No description provided for @mcpServerNameDuplicate.
  ///
  /// In en, this message translates to:
  /// **'Duplicate MCP server name `{name}`.'**
  String mcpServerNameDuplicate(String name);

  /// No description provided for @mcpCommandRequired.
  ///
  /// In en, this message translates to:
  /// **'MCP server `{name}` needs a command.'**
  String mcpCommandRequired(String name);

  /// No description provided for @mcpUrlRequired.
  ///
  /// In en, this message translates to:
  /// **'MCP server `{name}` needs a URL.'**
  String mcpUrlRequired(String name);

  /// No description provided for @mcpUrlScheme.
  ///
  /// In en, this message translates to:
  /// **'MCP server `{name}` needs an http or https URL.'**
  String mcpUrlScheme(String name);

  /// No description provided for @mcpBadLine.
  ///
  /// In en, this message translates to:
  /// **'MCP server `{name}` has a malformed line: `{line}`.'**
  String mcpBadLine(String name, String line);

  /// No description provided for @mcpKeyDuplicate.
  ///
  /// In en, this message translates to:
  /// **'MCP server `{name}` repeats `{key}`.'**
  String mcpKeyDuplicate(String name, String key);

  /// No description provided for @saveFailed.
  ///
  /// In en, this message translates to:
  /// **'Save failed: {error}'**
  String saveFailed(String error);

  /// No description provided for @loadFailed.
  ///
  /// In en, this message translates to:
  /// **'Failed to load config: {error}'**
  String loadFailed(String error);

  /// No description provided for @savedConfig.
  ///
  /// In en, this message translates to:
  /// **'Saved config.json: {summary}'**
  String savedConfig(String summary);

  /// No description provided for @providerNameRequired.
  ///
  /// In en, this message translates to:
  /// **'Every provider must have a name.'**
  String get providerNameRequired;

  /// No description provided for @providerNameDuplicate.
  ///
  /// In en, this message translates to:
  /// **'Duplicate provider name `{name}`.'**
  String providerNameDuplicate(String name);

  /// No description provided for @providerBaseUrlRequired.
  ///
  /// In en, this message translates to:
  /// **'Provider `{name}` must have a Base URL.'**
  String providerBaseUrlRequired(String name);

  /// No description provided for @modelNameRequired.
  ///
  /// In en, this message translates to:
  /// **'Every model in provider `{provider}` must have a name.'**
  String modelNameRequired(String provider);

  /// No description provided for @modelNameDuplicate.
  ///
  /// In en, this message translates to:
  /// **'Duplicate model name `{name}`.'**
  String modelNameDuplicate(String name);

  /// No description provided for @contextWindowField.
  ///
  /// In en, this message translates to:
  /// **'context window for `{name}`'**
  String contextWindowField(String name);

  /// No description provided for @maxOutputField.
  ///
  /// In en, this message translates to:
  /// **'max output tokens for `{name}`'**
  String maxOutputField(String name);

  /// No description provided for @invalidPositiveInteger.
  ///
  /// In en, this message translates to:
  /// **'Invalid {field}: `{value}` (expected a positive integer).'**
  String invalidPositiveInteger(String field, String value);

  /// No description provided for @invalidGreaterThanZero.
  ///
  /// In en, this message translates to:
  /// **'Invalid {field}: must be greater than 0.'**
  String invalidGreaterThanZero(String field);

  /// No description provided for @untitledProvider.
  ///
  /// In en, this message translates to:
  /// **'Untitled provider'**
  String get untitledProvider;

  /// No description provided for @deleteProvider.
  ///
  /// In en, this message translates to:
  /// **'Delete provider'**
  String get deleteProvider;

  /// No description provided for @modelsCount.
  ///
  /// In en, this message translates to:
  /// **'MODELS ({count})'**
  String modelsCount(int count);

  /// No description provided for @addModel.
  ///
  /// In en, this message translates to:
  /// **'+ Add model'**
  String get addModel;

  /// No description provided for @noModelsInProvider.
  ///
  /// In en, this message translates to:
  /// **'No models added to this provider yet.'**
  String get noModelsInProvider;

  /// No description provided for @untitledModel.
  ///
  /// In en, this message translates to:
  /// **'Untitled model'**
  String get untitledModel;

  /// No description provided for @deleteModel.
  ///
  /// In en, this message translates to:
  /// **'Delete model'**
  String get deleteModel;

  /// No description provided for @providerName.
  ///
  /// In en, this message translates to:
  /// **'Provider name'**
  String get providerName;

  /// No description provided for @providerNameHint.
  ///
  /// In en, this message translates to:
  /// **'e.g. openai, anthropic'**
  String get providerNameHint;

  /// No description provided for @protocol.
  ///
  /// In en, this message translates to:
  /// **'Protocol'**
  String get protocol;

  /// No description provided for @baseUrl.
  ///
  /// In en, this message translates to:
  /// **'Base URL'**
  String get baseUrl;

  /// No description provided for @apiKey.
  ///
  /// In en, this message translates to:
  /// **'API Key'**
  String get apiKey;

  /// No description provided for @authHeader.
  ///
  /// In en, this message translates to:
  /// **'API Key Header'**
  String get authHeader;

  /// No description provided for @apiKeyPlaceholder.
  ///
  /// In en, this message translates to:
  /// **'API key'**
  String get apiKeyPlaceholder;

  /// No description provided for @hideApiKey.
  ///
  /// In en, this message translates to:
  /// **'Hide API key'**
  String get hideApiKey;

  /// No description provided for @showApiKey.
  ///
  /// In en, this message translates to:
  /// **'Show API key'**
  String get showApiKey;

  /// No description provided for @modelName.
  ///
  /// In en, this message translates to:
  /// **'Model name'**
  String get modelName;

  /// No description provided for @modelNameHint.
  ///
  /// In en, this message translates to:
  /// **'e.g. gpt-5.4, claude-sonnet-4-5'**
  String get modelNameHint;

  /// No description provided for @upstreamId.
  ///
  /// In en, this message translates to:
  /// **'Upstream ID (optional)'**
  String get upstreamId;

  /// No description provided for @upstreamIdHint.
  ///
  /// In en, this message translates to:
  /// **'Defaults to model name'**
  String get upstreamIdHint;

  /// No description provided for @contextWindow.
  ///
  /// In en, this message translates to:
  /// **'Context window'**
  String get contextWindow;

  /// No description provided for @contextWindowHint.
  ///
  /// In en, this message translates to:
  /// **'e.g. 200000'**
  String get contextWindowHint;

  /// No description provided for @maxOutputTokens.
  ///
  /// In en, this message translates to:
  /// **'Max output tokens'**
  String get maxOutputTokens;

  /// No description provided for @maxOutputHint.
  ///
  /// In en, this message translates to:
  /// **'Default 8192'**
  String get maxOutputHint;

  /// No description provided for @imageInput.
  ///
  /// In en, this message translates to:
  /// **'Image input'**
  String get imageInput;

  /// No description provided for @modelCount.
  ///
  /// In en, this message translates to:
  /// **'{count, plural, =1{1 model} other{{count} models}}'**
  String modelCount(int count);

  /// No description provided for @ctxCount.
  ///
  /// In en, this message translates to:
  /// **'{tokens} ctx'**
  String ctxCount(String tokens);

  /// No description provided for @outCount.
  ///
  /// In en, this message translates to:
  /// **'{tokens} out'**
  String outCount(String tokens);

  /// No description provided for @vision.
  ///
  /// In en, this message translates to:
  /// **'vision'**
  String get vision;

  /// No description provided for @storyDecisions.
  ///
  /// In en, this message translates to:
  /// **'Story decisions'**
  String get storyDecisions;

  /// No description provided for @rewindStory.
  ///
  /// In en, this message translates to:
  /// **'Roll back to a decision'**
  String get rewindStory;

  /// No description provided for @rewindStoryWarning.
  ///
  /// In en, this message translates to:
  /// **'Rolling back discards what came after the chosen point, including its logs. This cannot be undone.'**
  String get rewindStoryWarning;

  /// No description provided for @rewindStoryStart.
  ///
  /// In en, this message translates to:
  /// **'Before the story began'**
  String get rewindStoryStart;

  /// No description provided for @rewindStoryStartNote.
  ///
  /// In en, this message translates to:
  /// **'Clear the play session and start again from its first scene.'**
  String get rewindStoryStartNote;

  /// No description provided for @exportStory.
  ///
  /// In en, this message translates to:
  /// **'Export story'**
  String get exportStory;

  /// No description provided for @exportAgent.
  ///
  /// In en, this message translates to:
  /// **'Export agent'**
  String get exportAgent;

  /// No description provided for @exportDone.
  ///
  /// In en, this message translates to:
  /// **'Export complete'**
  String get exportDone;

  /// No description provided for @importDone.
  ///
  /// In en, this message translates to:
  /// **'Import complete'**
  String get importDone;

  /// No description provided for @bundleSavedTo.
  ///
  /// In en, this message translates to:
  /// **'Saved to {path}'**
  String bundleSavedTo(String path);

  /// No description provided for @attachmentSave.
  ///
  /// In en, this message translates to:
  /// **'Save attachment'**
  String get attachmentSave;

  /// No description provided for @attachmentSavedTo.
  ///
  /// In en, this message translates to:
  /// **'Saved to {path}'**
  String attachmentSavedTo(String path);

  /// No description provided for @attachmentDownloadFailed.
  ///
  /// In en, this message translates to:
  /// **'The attachment could not be fetched from the daemon.'**
  String get attachmentDownloadFailed;

  /// No description provided for @importedStory.
  ///
  /// In en, this message translates to:
  /// **'Imported story {name} with {saves} saves and {media} media files.'**
  String importedStory(String name, int saves, int media);

  /// No description provided for @importedAgent.
  ///
  /// In en, this message translates to:
  /// **'Imported agent {name} with {agents} agents and {media} media files.'**
  String importedAgent(String name, int agents, int media);

  /// No description provided for @bundleWarnings.
  ///
  /// In en, this message translates to:
  /// **'Warnings:\n{warnings}'**
  String bundleWarnings(String warnings);

  /// No description provided for @storyAdvancing.
  ///
  /// In en, this message translates to:
  /// **'Story moves on'**
  String get storyAdvancing;

  /// No description provided for @mediaFlowTooLong.
  ///
  /// In en, this message translates to:
  /// **'The media flow is at most {max} characters'**
  String mediaFlowTooLong(int max);

  /// No description provided for @backgroundTasks.
  ///
  /// In en, this message translates to:
  /// **'Background tasks {count}'**
  String backgroundTasks(int count);

  /// No description provided for @backgroundTasksTitle.
  ///
  /// In en, this message translates to:
  /// **'Background tasks'**
  String get backgroundTasksTitle;

  /// No description provided for @backgroundTasksEmpty.
  ///
  /// In en, this message translates to:
  /// **'No background tasks are running.'**
  String get backgroundTasksEmpty;

  /// No description provided for @backToParentAgent.
  ///
  /// In en, this message translates to:
  /// **'Back to parent agent'**
  String get backToParentAgent;
}

class _AppLocalizationsDelegate
    extends LocalizationsDelegate<AppLocalizations> {
  const _AppLocalizationsDelegate();

  @override
  Future<AppLocalizations> load(Locale locale) {
    return SynchronousFuture<AppLocalizations>(lookupAppLocalizations(locale));
  }

  @override
  bool isSupported(Locale locale) =>
      <String>['en', 'zh'].contains(locale.languageCode);

  @override
  bool shouldReload(_AppLocalizationsDelegate old) => false;
}

AppLocalizations lookupAppLocalizations(Locale locale) {
  // Lookup logic when only language code is specified.
  switch (locale.languageCode) {
    case 'en':
      return AppLocalizationsEn();
    case 'zh':
      return AppLocalizationsZh();
  }

  throw FlutterError(
    'AppLocalizations.delegate failed to load unsupported locale "$locale". This is likely '
    'an issue with the localizations generation tool. Please file an issue '
    'on GitHub with a reproducible sample app and the gen-l10n configuration '
    'that was used.',
  );
}
