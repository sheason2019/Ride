import 'dart:async';
import 'dart:io';
import 'dart:typed_data';

import 'package:file_selector/file_selector.dart';
import 'package:super_clipboard/super_clipboard.dart';

class Attachment {
  Attachment(this.mediaType, this.bytes);

  final String mediaType;
  final Uint8List bytes;
}

const _imageTypes = <String, String>{
  'png': 'image/png',
  'jpg': 'image/jpeg',
  'jpeg': 'image/jpeg',
  'gif': 'image/gif',
  'webp': 'image/webp',
};

/// The images the clipboard can carry, in the order they are preferred.
const _clipboardImages = [
  (Formats.png, 'image/png'),
  (Formats.jpeg, 'image/jpeg'),
  (Formats.gif, 'image/gif'),
  (Formats.webp, 'image/webp'),
];

String? _mediaTypeOf(String name) {
  final dot = name.lastIndexOf('.');
  if (dot < 0) return null;
  return _imageTypes[name.substring(dot + 1).toLowerCase()];
}

/// Picks images from the system dialog.
Future<List<Attachment>> pickImages() async {
  const group = XTypeGroup(
    label: 'images',
    extensions: ['png', 'jpg', 'jpeg', 'gif', 'webp'],
  );
  final files = await openFiles(acceptedTypeGroups: [group]);
  final picked = <Attachment>[];
  for (final file in files) {
    final bytes = await file.readAsBytes();
    picked.add(Attachment(_mediaTypeOf(file.name) ?? 'image/jpeg', bytes));
  }
  return picked;
}

/// Reads the images the system clipboard holds now: copied image data, or
/// image files copied from a file manager. Empty when it holds none.
Future<List<Attachment>> pasteImages() async {
  final clipboard = SystemClipboard.instance;
  if (clipboard == null) return const [];
  final ClipboardReader reader;
  try {
    reader = await clipboard.read();
  } catch (_) {
    return const [];
  }
  final pasted = <Attachment>[];
  for (final item in reader.items) {
    try {
      final attachment = await _attachmentOf(item);
      if (attachment != null) pasted.add(attachment);
    } catch (_) {
      // A format the platform cannot hand over is not an image to paste.
    }
  }
  return pasted;
}

Future<Attachment?> _attachmentOf(ClipboardDataReader item) async {
  for (final (format, mediaType) in _clipboardImages) {
    if (!item.canProvide(format)) continue;
    final bytes = await _readFile(item, format);
    if (bytes != null && bytes.isNotEmpty) {
      return Attachment(mediaType, bytes);
    }
  }
  if (!item.canProvide(Formats.fileUri)) return null;
  final uri = await item.readValue(Formats.fileUri);
  if (uri == null || uri.scheme != 'file') return null;
  final name = uri.path;
  final mediaType = _mediaTypeOf(name);
  if (mediaType == null) return null;
  try {
    final bytes = await File(uri.toFilePath()).readAsBytes();
    return bytes.isEmpty ? null : Attachment(mediaType, bytes);
  } catch (_) {
    return null;
  }
}

Future<Uint8List?> _readFile(
  ClipboardDataReader item,
  FileFormat format,
) async {
  final reading = Completer<Uint8List?>();
  final progress = item.getFile(
    format,
    (file) async {
      try {
        reading.complete(await file.readAll());
      } catch (error, stack) {
        reading.completeError(error, stack);
      }
    },
    onError: (error) {
      if (!reading.isCompleted) reading.completeError(error);
    },
  );
  if (progress == null) return null;
  try {
    return await reading.future;
  } catch (_) {
    return null;
  }
}
