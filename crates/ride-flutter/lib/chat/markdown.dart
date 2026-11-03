import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter_markdown_plus/flutter_markdown_plus.dart';
import 'package:markdown/markdown.dart' as md;

import '../app_state.dart';
import '../theme.dart';
import '../ui/panel.dart';
import 'chat_image.dart';
import 'media.dart';

/// The reading typography of a message: what markdown renders to, and what a
/// message a person wrote is set in.
const bodyStyle = TextStyle(fontSize: 14, height: 1.58);

/// What a stylesheet was built for: the colours it reads off the theme. A
/// sheet built for the same colours is the same sheet, and handing back the
/// one already built is what keeps a markdown widget from parsing its text
/// again — it reparses whenever the sheet it is given is not the sheet it
/// had, and a new object is never the one it had, however alike the two look.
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

final Map<_SheetKey, MarkdownStyleSheet> _sheets = {};

/// What the theme says a sheet is built from, and the sheet itself.
MarkdownStyleSheet _sheet(
  String kind,
  BuildContext context,
  MarkdownStyleSheet Function(FluentThemeData theme, Color accent, Color muted)
  build,
) {
  final theme = FluentTheme.of(context);
  final accent = theme.accentColor.defaultBrushFor(theme.brightness);
  final muted = theme.resources.textFillColorSecondary;
  final key = _SheetKey(kind, theme.brightness, accent, muted);
  return _sheets.putIfAbsent(key, () => build(theme, accent, muted));
}

/// The reading typography of the Dioxus page: 14px body, mono code, flat
/// code blocks and bordered tables.
MarkdownStyleSheet markdownStyle(BuildContext context) => _sheet(
  'answer',
  context,
  (theme, accent, muted) => _markdownStyle(theme, accent),
);

MarkdownStyleSheet _markdownStyle(FluentThemeData theme, Color accent) {
  const body = bodyStyle;
  return MarkdownStyleSheet(
    p: body,
    a: TextStyle(color: accent, decoration: TextDecoration.underline),
    em: const TextStyle(fontStyle: FontStyle.italic),
    strong: const TextStyle(fontWeight: FontWeight.w600),
    del: const TextStyle(decoration: TextDecoration.lineThrough),
    // Inline code draws in the text's own flow — a marked-up span, the way
    // a web style sheet sets it — so a long token breaks with the Chinese
    // around it instead of being pushed to a line of its own. The fill is
    // GitHub's: a wash over the page's colour, named by the brightness.
    code: mono.copyWith(
      fontSize: 12.5,
      backgroundColor: theme.brightness == Brightness.dark
          ? const Color(0x666E7681)
          : const Color(0x33AFB8C1),
    ),
    codeblockPadding: const EdgeInsets.fromLTRB(12, 16, 12, 4),
    codeblockDecoration: const BoxDecoration(),
    blockquotePadding: const EdgeInsets.only(left: 12),
    horizontalRuleDecoration: BoxDecoration(
      border: Border(
        top: BorderSide(color: theme.resources.dividerStrokeColorDefault),
      ),
    ),
    blockSpacing: 12,
    listBullet: body,
    h1: const TextStyle(fontSize: 24, fontWeight: FontWeight.w600, height: 1.3),
    h2: const TextStyle(fontSize: 20, fontWeight: FontWeight.w600, height: 1.3),
    h3: const TextStyle(fontSize: 17, fontWeight: FontWeight.w600, height: 1.3),
    h4: const TextStyle(fontSize: 15, fontWeight: FontWeight.w600, height: 1.3),
    h5: const TextStyle(fontSize: 14, fontWeight: FontWeight.w600, height: 1.3),
    h6: const TextStyle(fontSize: 13, fontWeight: FontWeight.w600, height: 1.3),
    tableHead: const TextStyle(fontSize: 13, fontWeight: FontWeight.w600),
    tableBody: const TextStyle(fontSize: 13, height: 1.5),
    tableHeadAlign: TextAlign.left,
    tableBorder: TableBorder.all(
      color: theme.resources.dividerStrokeColorDefault,
    ),
    tableCellsPadding: const EdgeInsets.symmetric(horizontal: 10, vertical: 6),
    tableHeadCellsDecoration: BoxDecoration(
      color: theme.resources.cardBackgroundFillColorDefault,
    ),
    tableVerticalAlignment: TableCellVerticalAlignment.top,
  );
}

/// The same reading style as an answer, quieter: thinking is a note beside
/// the answer, not a second voice.
MarkdownStyleSheet thinkingStyle(BuildContext context) => _sheet(
  'thinking',
  context,
  (theme, accent, muted) => _thinkingStyle(theme, accent, muted),
);

MarkdownStyleSheet _thinkingStyle(
  FluentThemeData theme,
  Color accent,
  Color muted,
) {
  final body = TextStyle(fontSize: 12.5, height: 1.55, color: muted);
  final base = _markdownStyle(theme, accent);
  return base.copyWith(
    p: body,
    em: body.copyWith(fontStyle: FontStyle.italic),
    strong: body.copyWith(fontWeight: FontWeight.w600),
    del: body.copyWith(decoration: TextDecoration.lineThrough),
    code: base.code?.copyWith(color: muted),
    listBullet: body,
    h1: body.copyWith(fontSize: 15.5, fontWeight: FontWeight.w600),
    h2: body.copyWith(fontSize: 14.5, fontWeight: FontWeight.w600),
    h3: body.copyWith(fontSize: 13.5, fontWeight: FontWeight.w600),
    h4: body.copyWith(fontSize: 13, fontWeight: FontWeight.w600),
    h5: body.copyWith(fontSize: 12.5, fontWeight: FontWeight.w600),
    h6: body.copyWith(fontSize: 12.5, fontWeight: FontWeight.w600),
    blockSpacing: 8,
    tableHead: body.copyWith(fontWeight: FontWeight.w600),
    tableBody: body,
  );
}

Map<String, MarkdownElementBuilder> markdownBuilders(
  Ride ride, [
  Map<String, dynamic>? sizes,
]) => {
  'pre': CodeBlockBuilder(),
  'img': _ImageBuilder(ride, sizes),
};

/// A fenced block reads as one panel: GitHub's own pair of surfaces — a
/// page-grey block in the light, a near-black one in the dark — so the code
/// stands off the page whichever theme reads it. Its language rides the
/// code's corner. Long lines wrap inside the panel.
class CodeBlockBuilder extends MarkdownElementBuilder {
  @override
  bool isBlockElement() => true;

  @override
  Widget? visitElementAfterWithContext(
    BuildContext context,
    md.Element element,
    TextStyle? preferredStyle,
    TextStyle? parentStyle,
  ) {
    var language = '';
    for (final child in element.children ?? const <md.Node>[]) {
      if (child is md.Element && child.tag == 'code') {
        final classes = child.attributes['class'] ?? '';
        language =
            RegExp(r'language-([^\s]+)').firstMatch(classes)?.group(1) ?? '';
        break;
      }
    }
    final theme = FluentTheme.of(context);
    final dark = theme.brightness == Brightness.dark;
    return Panel(
      padding: EdgeInsets.zero,
      borderColor: Colors.transparent,
      background: dark ? const Color(0xFF161B22) : const Color(0xFFF6F8FA),
      child: Stack(
        children: [
          Padding(
            // A block that names its language starts under it, four below:
            // the label is five from the top and ten and a half tall.
            padding: EdgeInsets.fromLTRB(12, language.isEmpty ? 16 : 20, 12, 8),
            // Code wraps in the column it is read in: a line wider than the
            // page is still read down the page, not sideways off it.
            child: SelectableText(
              element.textContent.trimRight(),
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
}

/// Markdown images become their alt text.
class _ImageBuilder extends MarkdownElementBuilder {
  _ImageBuilder(this.ride, this.sizes);

  final Ride ride;
  final Map<String, dynamic>? sizes;

  @override
  Widget? visitElementAfterWithContext(
    BuildContext context,
    md.Element element,
    TextStyle? preferredStyle,
    TextStyle? parentStyle,
  ) {
    final src = element.attributes['src'] ?? '';
    final alt = element.attributes['alt'] ?? '';
    // Narration may only show workspace assets or data URLs: a model-written
    // remote URL is not a reason to make the client fetch an arbitrary host.
    final (width, height) = _sizeOf(src);
    if (assetPath(src) case final asset?) {
      // A prompt's template (`asset:<path>`) is not a handle: drawing it
      // would reserve a picture-sized box for an image that can never load.
      if (!isMediaPath(ride, asset)) return null;
      return ChatImage(
        ride: ride,
        url: src,
        alt: alt,
        width: width,
        height: height,
      );
    }
    if (src.startsWith('data:')) {
      return ChatImage(ride: ride, url: src, alt: alt);
    }
    if (alt.isEmpty || templateText.hasMatch(alt)) return null;
    return Text(
      alt,
      style: TextStyle(
        fontStyle: FontStyle.italic,
        color: FluentTheme.of(context).resources.textFillColorSecondary,
      ),
    );
  }

  /// The size the row's view reports for `src`, when it reports one.
  (int?, int?) _sizeOf(String src) {
    final sizes = this.sizes;
    final asset = assetPath(src);
    if (sizes == null || asset == null) return (null, null);
    final size = sizes[asset];
    if (size is List && size.length == 2) {
      final width = (size[0] as num?)?.toInt();
      final height = (size[1] as num?)?.toInt();
      if (width != null && height != null && width > 0 && height > 0) {
        return (width, height);
      }
    }
    return (null, null);
  }
}
