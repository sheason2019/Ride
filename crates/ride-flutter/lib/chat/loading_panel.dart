import 'package:fluent_ui/fluent_ui.dart';

import '../l10n/l10n.dart';

/// The one thing a conversation shows while it is not ready to be read: how
/// much of it has arrived, once the daemon says how much there is.
class LoadingPanel extends StatelessWidget {
  const LoadingPanel({super.key, this.progress});

  final ({int done, int total})? progress;

  @override
  Widget build(BuildContext context) {
    final progress = this.progress;
    final theme = FluentTheme.of(context);
    final muted = theme.resources.textFillColorSecondary;
    if (progress == null || progress.total <= 0) {
      return const Center(
        child: SizedBox(
          width: 20,
          height: 20,
          child: ProgressRing(strokeWidth: 2),
        ),
      );
    }
    final value = (progress.done / progress.total).clamp(0.0, 1.0);
    return Center(
      child: SizedBox(
        width: 300,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Row(
              crossAxisAlignment: CrossAxisAlignment.baseline,
              textBaseline: TextBaseline.alphabetic,
              children: [
                Expanded(
                  child: Text(
                    context.l10n.loadingConversation,
                    style: TextStyle(fontSize: 12.5, color: muted),
                  ),
                ),
                Text(
                  '${(value * 100).round()}%',
                  style: const TextStyle(fontSize: 13),
                ),
              ],
            ),
            const SizedBox(height: 10),
            // Fluent reads 0 to 100, not 0 to 1.
            ProgressBar(value: value * 100, strokeWidth: 4),
            const SizedBox(height: 8),
            Text(
              '${formatBytes(progress.done)} / ${formatBytes(progress.total)}',
              style: TextStyle(fontSize: 11, color: muted),
            ),
          ],
        ),
      ),
    );
  }
}

/// A byte count as a screen reads it.
String formatBytes(int bytes) {
  if (bytes >= 1024 * 1024) {
    return '${(bytes / (1024 * 1024)).toStringAsFixed(1)} MB';
  }
  return '${(bytes / 1024).round()} KB';
}
