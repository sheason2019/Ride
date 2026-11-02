import 'dart:io';

import 'package:flutter/widgets.dart';

import '../app_state.dart';

/// A page that submits slash lines. The domain's menu names the command and
/// its arguments and says which side answers it; the page supplies only what
/// it does about each kind.
mixin SlashDispatch<T extends StatefulWidget> on State<T> {
  Ride get ride;

  /// Runs the command the domain's menu names; false when the line names
  /// none, so the page sends it as a message instead. `selected` is the
  /// highlighted match of a partial line.
  Future<bool> submitSlash(String text, {int selected = 0}) async {
    final resolved = ride.resolveSlash(text, selected);
    if (resolved == null) return false;
    final line = resolved.line;
    switch (resolved.kind) {
      case 'help':
        slashHelp();
      case 'reload':
        await slashReload();
      case 'exit':
        exit(0);
      case 'new':
        await slashNew(resolved.args, line);
      case 'models':
        await slashModels(resolved.args);
      case 'rewind':
        await slashRewind(fork: false);
      case 'fork':
        await slashRewind(fork: true);
      default:
        await slashRun(
          resolved.name,
          line,
          known: resolved.kind != null,
        );
    }
    return true;
  }

  void slashHelp();

  Future<void> slashReload();

  Future<void> slashNew(String args, String line);

  Future<void> slashModels(String args);

  Future<void> slashRewind({required bool fork});

  /// A command the daemon runs, or one the page cannot run on its own.
  Future<void> slashRun(String name, String line, {required bool known});
}
