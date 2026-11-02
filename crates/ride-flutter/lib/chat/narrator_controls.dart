import 'package:fluent_ui/fluent_ui.dart';

import '../app_state.dart';
import '../l10n/l10n.dart';

/// The Story's own controls, at the end of the narrator: a question card owns
/// the turn while one waits, and an idle Story starts or goes on here.
class NarratorControls extends StatelessWidget {
  const NarratorControls({
    super.key,
    required this.ride,
    required this.busy,
    required this.archived,
    required this.started,
    required this.onAdvance,
    required this.onInterrupt,
  });

  final Ride ride;
  final bool busy;
  final bool archived;
  final bool started;
  final VoidCallback onAdvance;
  final VoidCallback onInterrupt;

  @override
  Widget build(BuildContext context) {
    if (ride.waiting != null) return const SizedBox.shrink();
    final l10n = context.l10n;
    final theme = FluentTheme.of(context);
    final muted = theme.resources.textFillColorSecondary;
    final Widget control;
    if (busy) {
      control = SizedBox(
        width: double.infinity,
        height: 34,
        child: Button(
          onPressed: onInterrupt,
          child: Row(
            mainAxisAlignment: MainAxisAlignment.center,
            children: [
              const Icon(FluentIcons.stop_solid, size: 12),
              const SizedBox(width: 6),
              Text(l10n.stop),
            ],
          ),
        ),
      );
    } else if (archived) {
      control = Text(
        l10n.storyArchived,
        style: TextStyle(fontSize: 12.5, color: muted),
      );
    } else {
      control = SizedBox(
        width: double.infinity,
        height: 34,
        child: FilledButton(
          onPressed: onAdvance,
          child: Row(
            mainAxisAlignment: MainAxisAlignment.center,
            children: [
              const Icon(FluentIcons.play_solid, size: 12),
              const SizedBox(width: 6),
              Text(started ? l10n.continueStory : l10n.generateStory),
            ],
          ),
        ),
      );
    }
    return Padding(
      padding: const EdgeInsets.only(top: 18, bottom: 24),
      child: Center(child: control),
    );
  }
}
