import 'package:fluent_ui/fluent_ui.dart';

import 'l10n/l10n.dart';
import 'src/rust/api.dart' show Failure;
import 'ui/failure_view.dart';

/// Shows the failure a preference write answered, when it answered one.
Future<void> reportFailure(BuildContext context, Failure? failure) async {
  if (failure != null) await showFailureDialog(context, failure);
}

/// The localized one-line description of a failure. The raw technical
/// message is kept for [failureDetails].
String failureSummary(BuildContext context, Failure failure) {
  final l10n = context.l10n;
  return switch (failure.code) {
    'daemon_running' => l10n.failureDaemonRunning,
    'config_parse' => l10n.failureConfigParse,
    'config_io' || 'config_serialize' => l10n.failureConfigIo,
    'daemon_bind' => l10n.failureBind,
    'transport' => l10n.failureTransport,
    'api' =>
      failure.status == null
          ? l10n.failureOther
          : l10n.failureApi(failure.status!),
    'stream' => l10n.failureStream,
    'credential' => l10n.failureCredential,
    'invalid_request' || 'invalid_json' || 'bad_body' => l10n.failureInvalid,
    'agent_busy' => l10n.failureAgentBusy,
    'unknown_agent' => l10n.failureUnknownAgent,
    'unknown_story' => l10n.failureUnknownStory,
    'unknown_narrator' => l10n.failureUnknownNarrator,
    'unknown_character' => l10n.failureUnknownCharacter,
    'unknown_asset' => l10n.failureUnknownAsset,
    'character_name_taken' => l10n.failureCharacterNameTaken,
    'agent_name_taken' => l10n.failureAgentNameTaken,
    'unknown_model' => l10n.failureUnknownModel,
    'no_model' => l10n.failureNoModel,
    'unknown_record' => l10n.failureUnknownRecord,
    'unknown_question' => l10n.failureUnknownQuestion,
    'unknown_command' => l10n.failureUnknownCommand,
    'usage' => l10n.failureUsage,
    'closed' => l10n.failureClosed,
    'url' => l10n.daemonUrlInvalid,
    'daemon_io' ||
    'daemon_address' ||
    'io' ||
    'json' ||
    'db' ||
    'corrupt' ||
    'other' => l10n.failureOther,
    _ => failure.message.isEmpty ? l10n.failureOther : failure.message,
  };
}

/// A localized summary with the raw technical text beneath it, for a form
/// banner: technical readers still see the daemon's own wording.
String errorText(BuildContext context, Object error) {
  final failure = error is Failure
      ? error
      : Failure(code: 'other', message: error.toString());
  final summary = failureSummary(context, failure);
  final message = failure.message.trim();
  if (message.isEmpty || summary.contains(message)) return summary;
  return '$summary\n$message';
}

/// The raw diagnostics: code, HTTP status, message and extra detail.
String failureDetails(Failure failure) {
  return [
    'code: ${failure.code}',
    if (failure.status != null) 'HTTP ${failure.status}',
    failure.message,
    if (failure.detail != null && failure.detail!.isNotEmpty) failure.detail!,
  ].join('\n');
}

/// Shows a failure where the screen has no banner of its own.
Future<void> showFailureDialog(BuildContext context, Object error) async {
  final failure = error is Failure
      ? error
      : Failure(code: 'other', message: error.toString());
  await showDialog<void>(
    context: context,
    barrierDismissible: true,
    builder: (context) => ContentDialog(
      title: Text(context.l10n.errorDetails),
      constraints: const BoxConstraints(maxWidth: 560, maxHeight: 520),
      content: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Text(
            failureSummary(context, failure),
            style: const TextStyle(fontSize: 13),
          ),
          const SizedBox(height: 10),
          FailureDetailsView(
            details: failureDetails(failure),
            showHeading: false,
          ),
        ],
      ),
      actions: [
        Button(
          onPressed: () => Navigator.pop(context),
          child: Text(context.l10n.close),
        ),
      ],
    ),
  );
}
