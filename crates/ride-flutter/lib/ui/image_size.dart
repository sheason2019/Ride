import 'dart:convert';
import 'dart:typed_data';
import 'dart:ui' show Size;

/// An image's size from a data URL, without decoding the whole payload: a
/// bounded prefix holds every header these formats need in practice. A JPEG
/// whose frame header sits past the prefix falls back to null, and the row
/// keeps a fixed default box instead of resizing later.
Size? imageSizeFromDataUrl(String url) {
  final comma = url.indexOf(',');
  if (comma < 0) return null;
  final body = url.substring(comma + 1);
  const maxChars = 96 * 1024;
  final end = body.length > maxChars ? maxChars - maxChars % 4 : body.length;
  try {
    return imageSize(base64Decode(body.substring(0, end)));
  } catch (_) {
    return null;
  }
}

/// An image's intrinsic size, read from its header before it is decoded.
/// PNG, JPEG, GIF, and WebP are the formats the workspace stores.
Size? imageSize(Uint8List bytes) {
  return _pngSize(bytes) ??
      _gifSize(bytes) ??
      _webpSize(bytes) ??
      _jpegSize(bytes);
}

Size? _pngSize(Uint8List bytes) {
  if (bytes.length < 24) return null;
  const signature = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
  for (var at = 0; at < signature.length; at++) {
    if (bytes[at] != signature[at]) return null;
  }
  if (bytes[12] != 0x49 || bytes[13] != 0x48) return null; // IHDR
  final width = _u32be(bytes, 16);
  final height = _u32be(bytes, 20);
  return _size(width, height);
}

Size? _gifSize(Uint8List bytes) {
  if (bytes.length < 10) return null;
  if (bytes[0] != 0x47 || bytes[1] != 0x49 || bytes[2] != 0x46) return null;
  return _size(_u16le(bytes, 6), _u16le(bytes, 8));
}

Size? _webpSize(Uint8List bytes) {
  if (bytes.length < 30) return null;
  if (bytes[0] != 0x52 ||
      bytes[1] != 0x49 ||
      bytes[2] != 0x46 ||
      bytes[3] != 0x46) {
    return null; // RIFF
  }
  if (bytes[8] != 0x57 || bytes[9] != 0x45 || bytes[10] != 0x42) return null;
  final chunk = String.fromCharCodes(bytes.sublist(12, 16));
  switch (chunk) {
    case 'VP8X':
      return _size(1 + _u24le(bytes, 24), 1 + _u24le(bytes, 27));
    case 'VP8 ':
      return _size(_u16le(bytes, 26) & 0x3FFF, _u16le(bytes, 28) & 0x3FFF);
    case 'VP8L':
      if (bytes[20] != 0x2F || bytes.length < 25) return null;
      final width = 1 + (((bytes[22] & 0x3F) << 8) | bytes[21]);
      final height =
          1 +
          (((bytes[24] & 0x0F) << 10) |
              (bytes[23] << 2) |
              ((bytes[22] & 0xC0) >> 6));
      return _size(width, height);
  }
  return null;
}

Size? _jpegSize(Uint8List bytes) {
  if (bytes.length < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8) return null;
  var at = 2;
  while (at + 9 < bytes.length) {
    if (bytes[at] != 0xFF) {
      at++;
      continue;
    }
    var marker = bytes[at + 1];
    while (marker == 0xFF) {
      at++;
      marker = bytes[at + 1];
    }
    // Standalone markers carry no length.
    if (marker == 0xD8 ||
        marker == 0xD9 ||
        (marker >= 0xD0 && marker <= 0xD7)) {
      at += 2;
      continue;
    }
    final length = _u16be(bytes, at + 2);
    // SOF0-SOF15, but not DHT (C4), JPG (C8), or DAC (CC).
    final frame =
        marker >= 0xC0 &&
        marker <= 0xCF &&
        marker != 0xC4 &&
        marker != 0xC8 &&
        marker != 0xCC;
    if (frame && at + 8 < bytes.length) {
      return _size(_u16be(bytes, at + 7), _u16be(bytes, at + 5));
    }
    if (length < 2) return null;
    at += 2 + length;
  }
  return null;
}

Size? _size(int width, int height) {
  if (width <= 0 || height <= 0) return null;
  return Size(width.toDouble(), height.toDouble());
}

int _u16be(Uint8List bytes, int at) => (bytes[at] << 8) | bytes[at + 1];

int _u16le(Uint8List bytes, int at) => bytes[at] | (bytes[at + 1] << 8);

int _u24le(Uint8List bytes, int at) =>
    bytes[at] | (bytes[at + 1] << 8) | (bytes[at + 2] << 16);

int _u32be(Uint8List bytes, int at) =>
    (bytes[at] << 24) |
    (bytes[at + 1] << 16) |
    (bytes[at + 2] << 8) |
    bytes[at + 3];
