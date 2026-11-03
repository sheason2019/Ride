import 'dart:math';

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

/// The reading typography of the Dioxus page: 14px body, mono code, flat
/// code blocks and bordered tables.
MarkdownStyleSheet markdownStyle(BuildContext context) {
  final theme = FluentTheme.of(context);
  final accent = theme.accentColor.defaultBrushFor(theme.brightness);
  const body = bodyStyle;
  return MarkdownStyleSheet(
    p: body,
    a: TextStyle(color: accent, decoration: TextDecoration.underline),
    em: const TextStyle(fontStyle: FontStyle.italic),
    strong: const TextStyle(fontWeight: FontWeight.w600),
    del: const TextStyle(decoration: TextDecoration.lineThrough),
    // Inline code draws through a builder: its size rides on the text
    // around it, so the style only names the code face and colour.
    code: mono,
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
MarkdownStyleSheet thinkingStyle(BuildContext context) {
  final theme = FluentTheme.of(context);
  final muted = theme.resources.textFillColorSecondary;
  final body = TextStyle(fontSize: 12.5, height: 1.55, color: muted);
  return markdownStyle(context).copyWith(
    p: body,
    em: body.copyWith(fontStyle: FontStyle.italic),
    strong: body.copyWith(fontWeight: FontWeight.w600),
    del: body.copyWith(decoration: TextDecoration.lineThrough),
    code: mono.copyWith(color: muted),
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
  'code': InlineCodeBuilder(),
  'img': _ImageBuilder(ride, sizes),
};

/// Inline code is a quiet chip of the code block's surface: a fill sized to
/// the token it marks, a shade smaller than the text around it — the way a
/// web style sheet sets it, so a long token does not take the line over. The
/// token keeps the style of its context — the size a heading or a paragraph
/// reads at, its weight and its line height — with only the code face and
/// colour laid over it, so a token in a heading reads as part of the heading
/// and a token in a note as part of the note.
class InlineCodeBuilder extends MarkdownElementBuilder {
  @override
  Widget? visitElementAfterWithContext(
    BuildContext context,
    md.Element element,
    TextStyle? preferredStyle,
    TextStyle? parentStyle,
  ) {
    final theme = FluentTheme.of(context);
    // Only the code face and colour are the code's own. The style sheet the
    // package hands over has the theme's body text merged into it field by
    // field, so reading it whole would drag the body's weight and height
    // over the heading's; the context style stays the whole truth.
    final style = (parentStyle ?? const TextStyle()).copyWith(
      fontFamily: preferredStyle?.fontFamily,
      fontFamilyFallback: preferredStyle?.fontFamilyFallback,
      color: preferredStyle?.color,
    );
    // The chip rides at a shade under its context, not the context's whole
    // size: inline code reads as marked-up text, not a block of its own.
    final around = style.fontSize ?? bodyStyle.fontSize!;
    final fontSize = around * 0.88;
    return Container(
      padding: EdgeInsets.symmetric(
        horizontal: fontSize * 0.26,
        vertical: fontSize * 0.05,
      ),
      decoration: BoxDecoration(
        color: theme.resources.controlFillColorSecondary,
        borderRadius: BorderRadius.circular(max(3.0, fontSize * 0.22)),
      ),
      child: Text(element.textContent, style: style.copyWith(fontSize: fontSize)),
    );
  }
}

/// A fenced block reads as one panel: a filled surface inside a thin stroke,
/// its language over the code's corner. Long lines wrap inside the panel.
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
    return Panel(
      padding: EdgeInsets.zero,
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
              style: mono.copyWith(fontSize: 12.5, height: 1.5),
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
