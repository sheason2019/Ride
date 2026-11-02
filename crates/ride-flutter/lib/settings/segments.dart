import 'package:fluent_ui/fluent_ui.dart';

import '../app_state.dart';
import '../errors.dart';
import '../l10n/l10n.dart';

class ThemeSegment extends StatelessWidget {
  const ThemeSegment({super.key, required this.ride});

  final Ride ride;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    return Segmented(
      children: [
        SegmentOption(
          label: l10n.followSystem,
          selected: ride.themeMode == 'system',
          onPressed: () => reportFailure(context, ride.setThemeMode('system')),
        ),
        const SizedBox(width: 2),
        SegmentOption(
          label: l10n.themeLight,
          selected: ride.themeMode == 'light',
          onPressed: () => reportFailure(context, ride.setThemeMode('light')),
        ),
        const SizedBox(width: 2),
        SegmentOption(
          label: l10n.themeDark,
          selected: ride.themeMode == 'dark',
          onPressed: () => reportFailure(context, ride.setThemeMode('dark')),
        ),
      ],
    );
  }
}

class LanguageSegment extends StatelessWidget {
  const LanguageSegment({super.key, required this.ride});

  final Ride ride;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    return Segmented(
      children: [
        SegmentOption(
          label: l10n.followSystem,
          selected: ride.localeMode == 'system',
          onPressed: () => reportFailure(context, ride.setLocaleMode('system')),
        ),
        const SizedBox(width: 2),
        SegmentOption(
          label: l10n.languageEnglish,
          selected: ride.localeMode == 'en',
          onPressed: () => reportFailure(context, ride.setLocaleMode('en')),
        ),
        const SizedBox(width: 2),
        SegmentOption(
          label: l10n.languageChinese,
          selected: ride.localeMode == 'zh',
          onPressed: () => reportFailure(context, ride.setLocaleMode('zh')),
        ),
      ],
    );
  }
}

class Segmented extends StatelessWidget {
  const Segmented({super.key, required this.children});

  final List<Widget> children;

  @override
  Widget build(BuildContext context) {
    final theme = FluentTheme.of(context);
    return Container(
      padding: const EdgeInsets.all(3),
      decoration: BoxDecoration(
        color: theme.resources.controlFillColorSecondary,
        borderRadius: BorderRadius.circular(9),
        border: Border.all(color: theme.resources.controlStrokeColorDefault),
      ),
      child: Row(mainAxisSize: MainAxisSize.min, children: children),
    );
  }
}

class SegmentOption extends StatelessWidget {
  const SegmentOption({
    super.key,
    required this.label,
    required this.selected,
    required this.onPressed,
  });

  final String label;
  final bool selected;
  final VoidCallback onPressed;

  @override
  Widget build(BuildContext context) {
    final theme = FluentTheme.of(context);
    return SizedBox(
      height: 26,
      child: Button(
        onPressed: onPressed,
        style: ButtonStyle(
          padding: const WidgetStatePropertyAll(
            EdgeInsets.symmetric(horizontal: 12),
          ),
          elevation: const WidgetStatePropertyAll(0),
          shape: const WidgetStatePropertyAll(
            RoundedRectangleBorder(
              borderRadius: BorderRadius.all(Radius.circular(6)),
            ),
          ),
          backgroundColor: WidgetStateProperty.resolveWith((states) {
            if (selected) {
              return theme.resources.textFillColorPrimary.withValues(
                alpha: 0.14,
              );
            }
            return ButtonThemeData.buttonColor(
              context,
              states,
              transparentWhenNone: true,
            );
          }),
        ),
        child: Text(
          label,
          style: TextStyle(
            fontSize: 12.5,
            fontWeight: FontWeight.w500,
            color: selected
                ? theme.resources.textFillColorPrimary
                : theme.resources.textFillColorSecondary,
          ),
        ),
      ),
    );
  }
}
