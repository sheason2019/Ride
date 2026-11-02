import 'dart:io';
import 'dart:typed_data';

import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter/services.dart' show LogicalKeyboardKey;
import 'package:photo_view/photo_view.dart';

/// Opens one image full screen with the package's gesture preview: pinch,
/// drag and double-tap to inspect it, Escape, the close button or the system
/// back to leave. The image itself is the page, so no dialog chrome sits
/// between the reader and the picture.
///
/// The window bar is outside the Navigator, so the page and its mask stay
/// below it.
Future<void> showImagePreview(
  BuildContext context, {
  Uint8List? bytes,
  String? path,
  String? url,
}) async {
  if (bytes == null && path == null && url == null) return;
  await showGeneralDialog<void>(
    context: context,
    barrierDismissible: true,
    barrierLabel: 'Close',
    barrierColor: Colors.black.withValues(alpha: 0.92),
    transitionDuration: const Duration(milliseconds: 160),
    pageBuilder: (context, _, _) =>
        _ImagePreview(bytes: bytes, path: path, url: url),
    transitionBuilder: (context, animation, _, child) =>
        FadeTransition(opacity: animation, child: child),
  );
}

class _ImagePreview extends StatelessWidget {
  const _ImagePreview({this.bytes, this.path, this.url});

  final Uint8List? bytes;
  final String? path;
  final String? url;

  @override
  Widget build(BuildContext context) {
    final ImageProvider<Object> provider = path != null
        ? FileImage(File(path!))
        : bytes != null
        ? MemoryImage(bytes!)
        : NetworkImage(url!);
    return CallbackShortcuts(
      bindings: {
        const SingleActivator(LogicalKeyboardKey.escape): () =>
            Navigator.of(context).maybePop(),
      },
      child: Focus(
        autofocus: true,
        child: Stack(
          fit: StackFit.expand,
          children: [
            PhotoView(
              imageProvider: provider,
              backgroundDecoration: const BoxDecoration(color: Colors.black),
              minScale: PhotoViewComputedScale.contained * 0.8,
              initialScale: PhotoViewComputedScale.contained,
              maxScale: PhotoViewComputedScale.covered * 3,
              loadingBuilder: (context, event) => const Center(
                child: ProgressRing(strokeWidth: 2, activeColor: Colors.white),
              ),
              errorBuilder: (context, error, stack) => const Center(
                child: Icon(
                  FluentIcons.picture,
                  size: 28,
                  color: Color(0x8CFFFFFF),
                ),
              ),
            ),
            Align(
              alignment: Alignment.topRight,
              child: SafeArea(
                child: Padding(
                  padding: const EdgeInsets.all(10),
                  child: IconButton(
                    icon: const Icon(
                      FluentIcons.chrome_close,
                      size: 16,
                      color: Colors.white,
                    ),
                    onPressed: () => Navigator.of(context).maybePop(),
                    style: ButtonStyle(
                      padding: const WidgetStatePropertyAll(EdgeInsets.all(9)),
                      shape: const WidgetStatePropertyAll(CircleBorder()),
                      backgroundColor: WidgetStatePropertyAll(
                        Colors.black.withValues(alpha: 0.45),
                      ),
                    ),
                  ),
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }
}
