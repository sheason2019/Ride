import 'dart:convert';

import 'package:flutter/widgets.dart';

import 'attachment.dart';

/// What the two composer pages share: the images they attach and paste, the
/// line a command completes, and the payload a message sends. A page owns
/// the field and says what it does when the draft changes.
mixin ComposerInput<T extends StatefulWidget> on State<T> {
  TextEditingController get composerText;
  FocusNode get composerFocus;
  List<Attachment> get composerAttachments;

  /// Called after an attachment changed the draft.
  void onComposerEdited() {}

  /// The images as the daemon reads them.
  List<Map<String, Object>> get composerImages => [
    for (final attachment in composerAttachments)
      {
        'media_type': attachment.mediaType,
        'data': base64Encode(attachment.bytes),
      },
  ];

  Future<void> attachImages() async {
    final picked = await pickImages();
    if (!mounted || picked.isEmpty) return;
    setState(() => composerAttachments.addAll(picked));
    onComposerEdited();
  }

  Future<void> pasteComposerImages() async {
    final pasted = await pasteImages();
    if (!mounted || pasted.isEmpty) return;
    setState(() => composerAttachments.addAll(pasted));
    onComposerEdited();
  }

  void completeComposer(String usage) {
    composerText.text = usage;
    composerText.selection = TextSelection.collapsed(offset: usage.length);
    composerFocus.requestFocus();
  }
}
