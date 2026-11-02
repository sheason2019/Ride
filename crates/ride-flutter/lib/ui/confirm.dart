import 'package:fluent_ui/fluent_ui.dart';

import '../l10n/l10n.dart';

/// Asks before a destructive action. Fluent puts a dialog's actions at its
/// trailing edge, sized to their labels; one action slot holds both.
Future<bool> confirmAction(
  BuildContext context, {
  required String title,
  required String body,
  String? action,
}) async {
  final l10n = context.l10n;
  final sure = await showDialog<bool>(
    context: context,
    builder: (context) => ContentDialog(
      title: Text(title),
      constraints: kDefaultContentDialogConstraints.copyWith(minWidth: 320),
      content: Text(body),
      actions: [
        Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            Button(
              onPressed: () => Navigator.pop(context, false),
              child: Text(l10n.cancel),
            ),
            const SizedBox(width: 8),
            FilledButton(
              onPressed: () => Navigator.pop(context, true),
              child: Text(action ?? l10n.delete),
            ),
          ],
        ),
      ],
    ),
  );
  return sure == true;
}
