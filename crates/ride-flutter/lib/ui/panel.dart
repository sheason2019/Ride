import 'package:fluent_ui/fluent_ui.dart';

/// A filled, hairlined panel: the surface machine-written text is read on,
/// whether it is a code block or a tool call's account.
class Panel extends StatelessWidget {
  const Panel({
    super.key,
    required this.child,
    this.padding = const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
    this.radius = 6,
    this.borderColor,
    this.background,
    this.minHeight,
  });

  final Widget child;
  final EdgeInsetsGeometry padding;
  final double radius;
  final Color? borderColor;
  /// The surface the panel fills with; the theme's own when null.
  final Color? background;
  final double? minHeight;

  @override
  Widget build(BuildContext context) {
    final theme = FluentTheme.of(context);
    return Container(
      width: double.infinity,
      constraints: minHeight == null
          ? null
          : BoxConstraints(minHeight: minHeight!),
      decoration: BoxDecoration(
        color: background ?? theme.resources.controlFillColorSecondary,
        border: Border.all(
          color: borderColor ?? theme.resources.cardStrokeColorDefault,
        ),
        borderRadius: BorderRadius.circular(radius),
      ),
      padding: padding,
      child: child,
    );
  }
}
