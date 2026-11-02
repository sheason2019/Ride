import 'dart:io';
import 'dart:typed_data';

import 'package:fluent_ui/fluent_ui.dart';

/// One image from wherever a reference put it: the file an `asset:` handle is
/// kept as, the bytes of a data URL, or a plain URL. Both the small thumbs
/// and the chat's pictures draw through this, so a new source is taught
/// once.
class MediaPicture extends StatelessWidget {
  const MediaPicture({
    super.key,
    this.bytes,
    this.path,
    this.url,
    this.width,
    this.height,
    required this.fit,
    this.cacheWidth,
    this.cacheHeight,
    required this.placeholder,
    required this.failed,
    this.framePlaceholder = false,
  });

  final Uint8List? bytes;
  final String? path;
  final String? url;
  final double? width;
  final double? height;
  final BoxFit fit;
  final int? cacheWidth;
  final int? cacheHeight;

  /// What stands in until the image can be drawn, and what stands in when it
  /// cannot.
  final Widget placeholder;
  final Widget failed;

  /// Whether the placeholder stays until the first frame is decoded, or only
  /// until the bytes are handed over.
  final bool framePlaceholder;

  @override
  Widget build(BuildContext context) {
    final path = this.path;
    final bytes = this.bytes;
    final url = this.url;
    if (path != null) {
      return Image.file(
        File(path),
        width: width,
        height: height,
        fit: fit,
        gaplessPlayback: true,
        cacheWidth: cacheWidth,
        cacheHeight: cacheHeight,
        frameBuilder: _frame,
        errorBuilder: (context, error, stack) => failed,
      );
    }
    if (bytes != null) {
      return Image.memory(
        bytes,
        width: width,
        height: height,
        fit: fit,
        gaplessPlayback: true,
        cacheWidth: cacheWidth,
        cacheHeight: cacheHeight,
        frameBuilder: _frame,
        errorBuilder: (context, error, stack) => failed,
      );
    }
    if (url != null) {
      return Image.network(
        url,
        width: width,
        height: height,
        fit: fit,
        gaplessPlayback: true,
        cacheWidth: cacheWidth,
        cacheHeight: cacheHeight,
        frameBuilder: _frame,
        errorBuilder: (context, error, stack) => failed,
      );
    }
    return placeholder;
  }

  Widget _frame(
    BuildContext context,
    Widget child,
    int? frame,
    bool wasSynchronouslyLoaded,
  ) {
    if (!framePlaceholder) return child;
    return frame != null || wasSynchronouslyLoaded ? child : placeholder;
  }
}
