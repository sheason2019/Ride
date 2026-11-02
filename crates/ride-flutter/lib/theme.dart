import 'package:fluent_ui/fluent_ui.dart';

/// A full-width hairline. Its colour and thickness come from the theme.
const lineDivider = Divider(size: 1);

/// Below this width the workspace turns the sidebar into a drawer.
const narrowLayoutWidth = 760.0;

/// The chat's reading column: every block of the page stands in it, so their
/// edges line up.
const readingColumnWidth = 780.0;
const readingColumnGutter = 24.0;

Widget readingColumn({required Widget child}) {
  return Center(
    child: ConstrainedBox(
      constraints: const BoxConstraints(maxWidth: readingColumnWidth),
      child: SizedBox(
        width: double.infinity,
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: readingColumnGutter),
          child: child,
        ),
      ),
    ),
  );
}

/// The face for code and other machine-written text: a monospace one the
/// platform has, its newest face first. Menlo ships with macOS, Cascadia
/// Mono with Windows 11 and Consolas with every Windows, the DejaVu and
/// Liberation faces with Linux and `monospace` with Android. Courier New
/// stands last only to keep the text monospace where none of those is
/// installed, for it reads as a typewriter beside the faces around it.
const mono = TextStyle(
  fontFamily: 'Menlo',
  fontFamilyFallback: [
    'Cascadia Mono',
    'Consolas',
    'DejaVu Sans Mono',
    'Liberation Mono',
    'monospace',
    'Courier New',
  ],
);

/// A button style for icon-only actions that should not add their own padding.
const flatIconButtonStyle = ButtonStyle(
  padding: WidgetStatePropertyAll(EdgeInsets.zero),
);

/// Both appearances select Fluent's defaults and leave every control colour to
/// Fluent: widgets never pass colours of their own.
FluentThemeData _rideTheme(Brightness brightness) {
  final theme = FluentThemeData(
    brightness: brightness,
    fontFamily: 'Noto Sans SC',
    dividerTheme: const DividerThemeData(
      thickness: 1,
      horizontalMargin: EdgeInsets.zero,
      verticalMargin: EdgeInsets.zero,
    ),
  );
  // The dialog spec: a subtitle over body text, 24px of padding, 8px corners,
  // and one surface — the actions sit on the dialog, not on a tinted footer.
  return theme.copyWith(
    dialogTheme: ContentDialogThemeData(
      decoration: BoxDecoration(
        color: theme.menuColor,
        borderRadius: BorderRadius.circular(8),
        boxShadow: kElevationToShadow[6],
      ),
      padding: const EdgeInsetsDirectional.only(
        start: 24,
        top: 24,
        end: 24,
        bottom: 24,
      ),
      titlePadding: const EdgeInsets.only(bottom: 12),
      titleStyle: theme.typography.subtitle,
      actionsDecoration: const BoxDecoration(),
      actionsPadding: const EdgeInsetsDirectional.only(
        start: 24,
        end: 24,
        bottom: 24,
      ),
    ),
  );
}

final rideLightTheme = _rideTheme(Brightness.light);
final rideDarkTheme = _rideTheme(Brightness.dark);

extension RideChrome on FluentThemeData {
  /// The chrome layer behind the title bar and sidebar.
  Color get chromeColor => resources.solidBackgroundFillColorSecondary;

  /// The hairline that separates chrome from the page.
  Color get hairlineColor => resources.dividerStrokeColorDefault;
}

/// Fluent's ghost button: no fill or border at rest, Fluent's own control fill
/// on hover and press.
ButtonStyle ghostButtonStyle(BuildContext context) {
  return ButtonStyle(
    backgroundColor: WidgetStateProperty.resolveWith(
      (states) => ButtonThemeData.buttonColor(
        context,
        states,
        transparentWhenNone: true,
      ),
    ),
    shape: const WidgetStatePropertyAll(
      RoundedRectangleBorder(
        borderRadius: BorderRadius.all(Radius.circular(4)),
      ),
    ),
    elevation: const WidgetStatePropertyAll(0),
    padding: const WidgetStatePropertyAll(
      EdgeInsets.symmetric(horizontal: 10, vertical: 8),
    ),
  );
}
