import 'package:flutter/widgets.dart';
import 'package:intl/intl.dart';

import '../l10n/l10n.dart';

/// A moment as a detail line reads it: `MM-DD HH:mm` in local time, empty
/// when the value is not a moment.
String shortTimeLabel(Object? value) {
  final time = value is DateTime
      ? value.toLocal()
      : value is String
      ? DateTime.tryParse(value)?.toLocal()
      : null;
  if (time == null) return '';
  String two(int part) => part.toString().padLeft(2, '0');
  return '${two(time.month)}-${two(time.day)} '
      '${two(time.hour)}:${two(time.minute)}';
}

/// When a conversation last moved, as a list reads it: the time for today,
/// "yesterday", the weekday within the week, then the date. The shape
/// WeChat's conversation list keeps, so an old entry stays a glance wide.
String conversationTimeLabel(
  BuildContext context,
  DateTime at, {
  DateTime? now,
}) {
  final local = at.toLocal();
  final current = (now ?? DateTime.now()).toLocal();
  final days = DateTime(
    current.year,
    current.month,
    current.day,
  ).difference(DateTime(local.year, local.month, local.day)).inDays;
  final locale = Intl.canonicalizedLocale(
    Localizations.localeOf(context).toLanguageTag(),
  );
  if (days <= 0) return DateFormat.Hm(locale).format(local);
  if (days == 1) return context.l10n.yesterday;
  if (days < 7) return DateFormat.EEEE(locale).format(local);
  if (local.year == current.year) return DateFormat.MMMd(locale).format(local);
  return DateFormat.yMd(locale).format(local);
}
