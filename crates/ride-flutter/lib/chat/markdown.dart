import 'package:fluent_ui/fluent_ui.dart';
import 'package:gpt_markdown/gpt_markdown.dart';
import 'package:material_ui/material_ui.dart' as m;

import '../app_state.dart';
import '../theme.dart';
import '../ui/panel.dart';
import 'chat_image.dart';
import 'media.dart';

/// The reading typography of a message: what markdown renders to, and what a
/// message a person wrote is set in.
const bodyStyle = TextStyle(fontSize: 14, height: 1.58);

/// What a sheet was built for: the colours it reads off the theme. A sheet
/// built for the same colours is the same sheet, and handing back the one
/// already built is what keeps a markdown widget from parsing its text again.
class _SheetKey {
  const _SheetKey(this.kind, this.brightness, this.accent, this.muted);

  /// Which sheet it is — an answer's, a thought's — so two kinds set from one
  /// theme are two sheets and not one.
  final String kind;
  final Brightness brightness;
  final Color accent;
  final Color muted;

  @override
  bool operator ==(Object other) =>
      other is _SheetKey &&
      other.kind == kind &&
      other.brightness == brightness &&
      other.accent == accent &&
      other.muted == muted;

  @override
  int get hashCode => Object.hash(kind, brightness, accent, muted);
}

final Map<_SheetKey, GptMarkdownStyleSheet> _sheets = {};

GptMarkdownStyleSheet _sheet(
  String kind,
  BuildContext context,
  GptMarkdownStyleSheet Function(FluentThemeData theme, Color accent, Color muted)
  build,
) {
  final theme = FluentTheme.of(context);
  final accent = theme.accentColor.defaultBrushFor(theme.brightness);
  final muted = theme.resources.textFillColorSecondary;
  final key = _SheetKey(kind, theme.brightness, accent, muted);
  return _sheets.putIfAbsent(key, () => build(theme, accent, muted));
}

/// The reading typography of the conversation: 14px body, mono code, flat
/// code blocks and bordered tables.
GptMarkdownStyleSheet markdownStyle(BuildContext context) => _sheet(
  'answer',
  context,
  (theme, accent, muted) => _markdownStyle(theme, accent),
);

GptMarkdownStyleSheet _markdownStyle(FluentThemeData theme, Color accent) {
  final dark = theme.brightness == Brightness.dark;
  return GptMarkdownStyleSheet(
    blockSpacing: 12,
    heading: HeadingStyle(
      textStyle: const TextStyle(
        fontSize: 20,
        fontWeight: FontWeight.w600,
        height: 1.3,
      ),
    ),
    link: LinkStyle(color: accent, decoration: TextDecoration.underline),
    // Inline code draws in the text's own flow — a marked-up span, the way a
    // web style sheet sets it — so a long token breaks with the Chinese
    // around it instead of being pushed to a line of its own. The fill is
    // GitHub's: a wash over the page's colour, named by the brightness.
    inlineCode: InlineCodeStyle(
      fontFamily: mono.fontFamily,
      fontSizeFactor: 12.5 / 14,
      backgroundColor: dark ? const Color(0x666E7681) : const Color(0x33AFB8C1),
    ),
    codeBlock: CodeBlockStyle(
      backgroundColor: dark ? const Color(0xFF161B22) : const Color(0xFFF6F8FA),
      fontFamily: mono.fontFamily,
      fontSize: 12.5,
      textColor: dark ? const Color(0xFFC9D1D9) : const Color(0xFF24292F),
      borderColor: Colors.transparent,
      borderRadius: const Radius.circular(8),
      padding: const EdgeInsets.fromLTRB(12, 16, 12, 8),
    ),
    table: TableStyle(
      borderColor: theme.resources.dividerStrokeColorDefault,
      cellPadding: const EdgeInsets.symmetric(horizontal: 10, vertical: 6),
      headerBackground: theme.resources.cardBackgroundFillColorDefault,
      headerTextStyle: const TextStyle(fontSize: 13, fontWeight: FontWeight.w600),
    ),
  );
}

/// The same reading style as an answer, quieter: thinking is a note beside
/// the answer, not a second voice.
GptMarkdownStyleSheet thinkingStyle(BuildContext context) => _sheet(
  'thinking',
  context,
  (theme, accent, muted) => _thinkingStyle(theme, accent, muted),
);

GptMarkdownStyleSheet _thinkingStyle(
  FluentThemeData theme,
  Color accent,
  Color muted,
) {
  final body = TextStyle(fontSize: 12.5, height: 1.55, color: muted);
  final base = _markdownStyle(theme, accent);
  return base.copyWith(
    blockSpacing: 8,
    heading: HeadingStyle(
      textStyle: body.copyWith(fontSize: 14.5, fontWeight: FontWeight.w600),
    ),
    table: TableStyle(
      borderColor: theme.resources.dividerStrokeColorDefault,
      cellPadding: const EdgeInsets.symmetric(horizontal: 10, vertical: 6),
      headerBackground: theme.resources.cardBackgroundFillColorDefault,
      headerTextStyle: body.copyWith(fontWeight: FontWeight.w600),
    ),
  );
}

/// A markdown body, drawn over the theme the conversation is set in.
///
/// `gpt_markdown` resolves its defaults through Material's `Theme`, and this
/// app is Fluent's: without a Material theme over the body, every colour it
/// does not name itself would be Material's own, and the conversation would be
/// drawn in a palette nothing else here uses. The theme below is built from the
/// Fluent one, so what the package leaves unset still reads as this app.
Widget markdownBody({
  required BuildContext context,
  required String text,
  required GptMarkdownStyleSheet styleSheet,
  Ride? ride,
  Map<String, dynamic>? sizes,
}) {
  final theme = FluentTheme.of(context);
  final dark = theme.brightness == Brightness.dark;
  final body = TextStyle(
    fontSize: 14,
    height: 1.58,
    color: theme.typography.body?.color,
  );
  return m.Theme(
    data: m.ThemeData(
      useMaterial3: true,
      brightness: dark ? m.Brightness.dark : m.Brightness.light,
      colorScheme: m.ColorScheme.fromSeed(
        seedColor: m.Color(theme.accentColor.defaultBrushFor(theme.brightness).toARGB32()),
        brightness: dark ? m.Brightness.dark : m.Brightness.light,
      ),
    ),
    child: GptMarkdown(
      text,
      style: body,
      styleSheet: styleSheet,
      codeBuilder: _codeBlock,
      imageBuilder: ride == null
          ? null
          : (context, url, width, height) => _image(
              context: context,
              ride: ride,
              url: url,
              alt: '',
              width: width?.round(),
              height: height?.round(),
              sizes: sizes,
            ),
    ),
  );
}

/// A markdown image, drawn as this app draws one.
///
/// Narration may only show workspace assets or data URLs: a model-written
/// remote URL is not a reason to make the client fetch an arbitrary host.
Widget _image({
  required BuildContext context,
  required Ride ride,
  required String url,
  required String alt,
  int? width,
  int? height,
  Map<String, dynamic>? sizes,
}) {
  final (sized, _) = _sizeOf(url, sizes);
  if (assetPath(url) case final asset?) {
    // A prompt's template (`asset:<path>`) is not a handle: drawing it would
    // reserve a picture-sized box for an image that can never load.
    if (!isMediaPath(ride, asset)) return const SizedBox.shrink();
    return ChatImage(
      ride: ride,
      url: url,
      alt: alt,
      width: sized?.$1 ?? width,
      height: sized?.$2 ?? height,
    );
  }
  if (url.startsWith('data:')) {
    return ChatImage(ride: ride, url: url, alt: alt);
  }
  if (alt.isEmpty || templateText.hasMatch(alt)) return const SizedBox.shrink();
  return Text(
    alt,
    style: TextStyle(
      fontStyle: FontStyle.italic,
      color: FluentTheme.of(context).resources.textFillColorSecondary,
    ),
  );
}

/// The size the row's view reports for `src`, when it reports one.
((int, int)?, bool) _sizeOf(String src, Map<String, dynamic>? sizes) {
  final asset = assetPath(src);
  if (sizes == null || asset == null) return (null, false);
  final size = sizes[asset];
  if (size is List && size.length == 2) {
    final width = (size[0] as num?)?.toInt();
    final height = (size[1] as num?)?.toInt();
    if (width != null && height != null && width > 0 && height > 0) {
      return ((width, height), true);
    }
  }
  return (null, false);
}

/// A fenced block reads as one panel: GitHub's own pair of surfaces — a
/// page-grey block in the light, a near-black one in the dark — so the code
/// stands off the page whichever theme reads it. Its language rides the
/// code's corner. Long lines wrap inside the panel: a line wider than the page
/// is still read down the page, not sideways off it.
Widget _codeBlock(BuildContext context, String language, String code, bool _) {
  final theme = FluentTheme.of(context);
  final dark = theme.brightness == Brightness.dark;
  return Panel(
    padding: EdgeInsets.zero,
    borderColor: Colors.transparent,
    background: dark ? const Color(0xFF161B22) : const Color(0xFFF6F8FA),
    child: Stack(
      children: [
        Padding(
          // A block that names its language starts under it, four below: the
          // label is five from the top and ten and a half tall.
          padding: EdgeInsets.fromLTRB(
            12,
            language.isEmpty ? 16 : 20,
            12,
            8,
          ),
          child: SelectableText(
            code.trimRight(),
            style: mono.copyWith(
              fontSize: 12.5,
              height: 1.5,
              color: dark ? const Color(0xFFC9D1D9) : const Color(0xFF24292F),
            ),
          ),
        ),
        if (language.isNotEmpty)
          Positioned(
            top: 5,
            right: 10,
            child: Text(
              language.toUpperCase(),
              style: TextStyle(
                fontSize: 10.5,
                height: 1,
                letterSpacing: 0.6,
                color: theme.resources.textFillColorSecondary,
              ),
            ),
          ),
      ],
    ),
  );
}
