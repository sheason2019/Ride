import 'package:fluent_ui/fluent_ui.dart';

import '../theme.dart';
import '../ui/page_header.dart';

/// A full page form: the chat's header and reading column, holding a settings
/// section instead of a conversation.
class FormPage extends StatelessWidget {
  const FormPage({
    super.key,
    required this.title,
    required this.child,
    this.onBack,
    this.actions = const [],
  });

  final String title;
  final Widget child;

  /// Leaves this page for the one below it. The header shows a back button
  /// when set.
  final VoidCallback? onBack;

  /// Buttons at the header's trailing edge.
  final List<Widget> actions;

  @override
  Widget build(BuildContext context) {
    return Column(
      children: [
        RidePageHeader(title: title, onBack: onBack, actions: actions),
        lineDivider,
        Expanded(
          child: SingleChildScrollView(
            // The form's extent is exact, so it keeps Fluent's scrollbar;
            // clamping stops the overscroll bounce that jittered its position.
            physics: const ClampingScrollPhysics(),
            padding: const EdgeInsets.symmetric(vertical: 8),
            child: readingColumn(
              child: Padding(
                padding: const EdgeInsets.only(bottom: 24),
                child: child,
              ),
            ),
          ),
        ),
      ],
    );
  }
}

/// A section heading: what it sets, and the buttons that act on it.
class FormHeader extends StatelessWidget {
  const FormHeader({
    super.key,
    required this.title,
    required this.description,
    this.actions = const [],
  });

  final String title;
  final String description;
  final List<Widget> actions;

  @override
  Widget build(BuildContext context) {
    final theme = FluentTheme.of(context);
    final heading = Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(
          title,
          style: const TextStyle(fontSize: 16, fontWeight: FontWeight.w600),
        ),
        const SizedBox(height: 4),
        Text(
          description,
          style: TextStyle(
            fontSize: 13,
            color: theme.resources.textFillColorSecondary,
          ),
        ),
      ],
    );
    if (actions.isEmpty) return heading;
    final buttons = Wrap(
      alignment: WrapAlignment.end,
      spacing: 8,
      runSpacing: 8,
      children: actions,
    );
    if (MediaQuery.sizeOf(context).width < 600) {
      return Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          heading,
          const SizedBox(height: 12),
          Align(alignment: Alignment.centerRight, child: buttons),
        ],
      );
    }
    return Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Expanded(child: heading),
        const SizedBox(width: 16),
        buttons,
      ],
    );
  }
}

/// The heading, an optional error banner, the card of fields and the actions
/// that submit them.
class FormSection extends StatelessWidget {
  const FormSection({
    super.key,
    required this.title,
    required this.description,
    required this.children,
    this.error,
  });

  final String title;
  final String description;
  final List<Widget> children;
  final String? error;

  @override
  Widget build(BuildContext context) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        FormHeader(title: title, description: description),
        const SizedBox(height: 16),
        if (error != null) ...[
          FormBanner(message: error!),
          const SizedBox(height: 16),
        ],
        Card(
          margin: EdgeInsets.zero,
          padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 12),
          borderRadius: BorderRadius.circular(14),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              for (var i = 0; i < children.length; i++) ...[
                if (i > 0) const SizedBox(height: 14),
                children[i],
              ],
            ],
          ),
        ),
      ],
    );
  }
}

class FormEntry extends StatelessWidget {
  const FormEntry({
    super.key,
    required this.label,
    required this.child,
    this.note,
    this.section = false,
  });

  final String label;
  final Widget child;
  final String? note;

  /// Whether the label heads a section: a title over its description and
  /// content, rather than a field's overline.
  final bool section;

  @override
  Widget build(BuildContext context) {
    final theme = FluentTheme.of(context);
    final muted = theme.resources.textFillColorSecondary;
    if (section) {
      return Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Text(
            label,
            style: const TextStyle(fontSize: 13.5, fontWeight: FontWeight.w600),
          ),
          if (note != null) ...[
            const SizedBox(height: 4),
            Text(
              note!,
              style: TextStyle(fontSize: 12.5, height: 1.45, color: muted),
            ),
          ],
          const SizedBox(height: 8),
          child,
        ],
      );
    }
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Text(
          label.toUpperCase(),
          style: TextStyle(fontSize: 11, letterSpacing: 0.7, color: muted),
        ),
        const SizedBox(height: 5),
        if (note != null) ...[
          Text(note!, style: TextStyle(fontSize: 13, color: muted)),
          const SizedBox(height: 5),
        ],
        child,
      ],
    );
  }
}

/// The sections of a page, as a compact segmented control: each tab's wire
/// value and its label.
class FormTabs extends StatelessWidget {
  const FormTabs({
    super.key,
    required this.tab,
    required this.onChanged,
    required this.tabs,
    this.mainAxisSize = MainAxisSize.max,
  });

  final String tab;
  final ValueChanged<String> onChanged;
  final List<(String, String)> tabs;
  final MainAxisSize mainAxisSize;

  @override
  Widget build(BuildContext context) {
    final theme = FluentTheme.of(context);
    return Row(
      mainAxisSize: mainAxisSize,
      children: [
        for (final (value, label) in tabs)
          Padding(
            padding: const EdgeInsets.only(right: 2),
            child: SizedBox(
              height: 28,
              child: Button(
                onPressed: () => onChanged(value),
                style: ButtonStyle(
                  padding: const WidgetStatePropertyAll(
                    EdgeInsets.symmetric(horizontal: 10),
                  ),
                  backgroundColor: WidgetStatePropertyAll(
                    value == tab
                        ? theme.accentColor
                              .defaultBrushFor(theme.brightness)
                              .withValues(alpha: 0.14)
                        : Colors.transparent,
                  ),
                  shape: const WidgetStatePropertyAll(
                    RoundedRectangleBorder(
                      borderRadius: BorderRadius.all(Radius.circular(7)),
                    ),
                  ),
                ),
                child: Text(label, style: const TextStyle(fontSize: 12.5)),
              ),
            ),
          ),
      ],
    );
  }
}

enum FormBannerKind { error, ok }

/// A tinted notice under a section heading.
class FormBanner extends StatelessWidget {
  const FormBanner({
    super.key,
    required this.message,
    this.kind = FormBannerKind.error,
  });

  final String message;
  final FormBannerKind kind;

  @override
  Widget build(BuildContext context) {
    final theme = FluentTheme.of(context);
    final tone = kind == FormBannerKind.error
        ? theme.resources.systemFillColorCritical
        : theme.accentColor.defaultBrushFor(theme.brightness);
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
      decoration: BoxDecoration(
        color: Color.alphaBlend(
          tone.withValues(alpha: 0.08),
          theme.resources.cardBackgroundFillColorDefault,
        ),
        border: Border.all(
          color: Color.alphaBlend(
            tone.withValues(alpha: 0.4),
            theme.resources.cardStrokeColorDefault,
          ),
        ),
        borderRadius: BorderRadius.circular(9),
      ),
      child: Text(
        message,
        style: TextStyle(
          fontSize: 12.5,
          color: kind == FormBannerKind.error
              ? tone
              : theme.resources.textFillColorPrimary,
        ),
      ),
    );
  }
}
