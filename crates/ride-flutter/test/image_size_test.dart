import 'dart:convert';
import 'dart:typed_data';
import 'dart:ui' show Size;

import 'package:flutter_test/flutter_test.dart';
import 'package:ride_gui/ui/image_size.dart';

void main() {
  test('PNG, GIF, WebP, and JPEG headers give their image size', () {
    final png = Uint8List.fromList([
      0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, // signature
      0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52, // IHDR
      0x00, 0x00, 0x02, 0x80, // width 640
      0x00, 0x00, 0x01, 0xE0, // height 480
    ]);
    expect(imageSize(png), const Size(640, 480));

    final gif = Uint8List.fromList([
      0x47, 0x49, 0x46, 0x38, 0x39, 0x61,
      0x40, 0x01, // width 320
      0xF0, 0x00, // height 240
    ]);
    expect(imageSize(gif), const Size(320, 240));

    final webp = Uint8List.fromList([
      0x52, 0x49, 0x46, 0x46, // RIFF
      0x00, 0x00, 0x00, 0x00,
      0x57, 0x45, 0x42, 0x50, // WEBP
      0x56, 0x50, 0x38, 0x58, // VP8X
      0x0A, 0x00, 0x00, 0x00,
      0x00, 0x00, 0x00, 0x00,
      0x7F, 0x02, 0x00, // width 640
      0xDF, 0x01, 0x00, // height 480
    ]);
    expect(imageSize(webp), const Size(640, 480));

    final jpeg = Uint8List.fromList([
      0xFF, 0xD8, // SOI
      0xFF, 0xC0, 0x00, 0x11, 0x08,
      0x01, 0xE0, // height 480
      0x02, 0x80, // width 640
      0x00, 0x00, 0x00, 0x00,
    ]);
    expect(imageSize(jpeg), const Size(640, 480));
  });

  test('bytes that are not an image have no size', () {
    expect(imageSize(Uint8List.fromList([1, 2, 3, 4])), isNull);
  });

  test('a data URL gives its size from a bounded prefix', () {
    final png = Uint8List.fromList([
      0x89,
      0x50,
      0x4E,
      0x47,
      0x0D,
      0x0A,
      0x1A,
      0x0A,
      0x00,
      0x00,
      0x00,
      0x0D,
      0x49,
      0x48,
      0x44,
      0x52,
      0x00,
      0x00,
      0x02,
      0x80,
      0x00,
      0x00,
      0x01,
      0xE0,
    ]);
    final url = 'data:image/png;base64,${base64Encode(png)}';
    expect(imageSizeFromDataUrl(url), const Size(640, 480));
  });

  test('a data URL that is not an image has no size', () {
    expect(imageSizeFromDataUrl('data:image/png;base64,AAAA'), isNull);
  });
}
