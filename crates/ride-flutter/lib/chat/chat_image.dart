import 'dart:math' as math;
import 'dart:typed_data';

import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter/foundation.dart' show compute;

import '../app_state.dart';
import '../ui/image_preview.dart';
import '../ui/image_size.dart';
import '../ui/media_picture.dart';
import '../ui/reference_images.dart';
import 'media.dart';

class ChatImage extends StatefulWidget {
  const ChatImage({
    super.key,
    required this.ride,
    required this.url,
    this.alt = '',
    this.width,
    this.height,
    this.side,
  });

  final Ride ride;
  final String url;
  final String alt;

  /// The intrinsic size the row was shaped with, when the document knows it:
  /// the box is reserved at the right ratio before any bytes are read.
  final int? width;
  final int? height;

  /// A square slot of this side that the image is cropped to fill: what an
  /// attachment is shown as, instead of the image whole in the text.
  final double? side;

  @override
  State<ChatImage> createState() => _ChatImageState();
}

class _ChatImageState extends State<ChatImage> {
  /// Decoded data-URL bytes, kept across row rebuilds so a row that scrolls
  /// away and back reuses the same bytes — and so the same image-cache entry
  /// — instead of decoding the payload again.
  static final Map<String, Uint8List> _dataBytes = {};
  static int _dataBytesTotal = 0;
  static const _dataBytesBudget = 32 * 1024 * 1024;

  /// The aspect ratio chosen for a reference at its first appearance, kept
  /// for the process. A row recreated after leaving the cache must reserve
  /// exactly the same height; a different one makes the list correct its
  /// offset under the reader.
  static final Map<String, double> _ratios = {};
  static const _ratioLimit = 512;

  static final Map<String, Future<Uint8List?>> _decoding = {};

  Uint8List? _bytes;
  String? _url;

  /// The local file an `asset:` reference is kept as.
  String? _path;
  bool _loading = true;
  int _generation = 0;
  double _ratio = 3 / 2;

  @override
  void initState() {
    super.initState();
    final ref = widget.url.trim();
    _ratio = _ratioOf(ref);
    _useHeld(ref);
  }

  @override
  void didUpdateWidget(covariant ChatImage old) {
    super.didUpdateWidget(old);
    if (old.url == widget.url) return;
    _generation++;
    _bytes = null;
    _url = null;
    _path = null;
    _loading = true;
    final ref = widget.url.trim();
    _ratio = _ratioOf(ref);
    _useHeld(ref);
  }

  /// Draws bytes this process already holds on the first frame; only a
  /// reference seen for the first time has to wait for the bridge.
  void _useHeld(String ref) {
    final asset = assetPath(ref);
    if (asset == null) {
      _load();
      return;
    }
    final path = widget.ride.heldMediaPath(
      widget.ride.selected ?? '',
      asset,
    );
    if (path == null) {
      _load();
      return;
    }
    _path = path;
    _loading = false;
  }

  /// The box's ratio, decided once per reference and never revised: the
  /// header is read from a bounded prefix of a data URL or from the size the
  /// daemon reported for an asset. Unknown sizes take the default.
  double _ratioOf(String ref) {
    final key = '${widget.ride.selected}|$ref';
    final picked = _ratios[key];
    if (picked != null) return picked;
    final width = widget.width;
    final height = widget.height;
    Size? size;
    if (width != null && height != null && width > 0 && height > 0) {
      size = Size(width.toDouble(), height.toDouble());
    } else {
      final bytes = _cachedBytes(ref);
      if (bytes != null) {
        size = imageSize(bytes);
      } else if (ref.startsWith('data:')) {
        size = imageSizeFromDataUrl(ref);
      } else if (assetPath(ref) case final asset?) {
        size = _keptSize(asset);
      }
    }
    final ratio = size == null || size.width <= 0 || size.height <= 0
        ? 3 / 2
        : size.width / size.height;
    _ratios[key] = ratio;
    while (_ratios.length > _ratioLimit) {
      _ratios.remove(_ratios.keys.first);
    }
    return ratio;
  }

  /// The size an `asset:` reference's kept file reports, when this client has
  /// the file: a header read, never a decode.
  Size? _keptSize(String path) {
    final size = widget.ride.mediaSize(widget.ride.selected ?? '', path);
    if (size == null || size.length != 2) return null;
    return Size(size[0].toDouble(), size[1].toDouble());
  }

  Future<void> _load() async {
    final ref = widget.url.trim();
    final generation = ++_generation;
    _loading = true;
    Uint8List? bytes;
    String? path;
    String? url;
    if (ref.startsWith('data:')) {
      // A multi-megabyte base64 payload is decoded off the UI thread; the box
      // already holds its final height, so the row does not move.
      bytes = _cachedBytes(ref) ?? await _decodeData(ref);
      if (bytes != null) _rememberBytes(ref, bytes);
    } else if (assetPath(ref) case final asset?) {
      // The bridge fetches it once and keeps it as a file under the owner's
      // media directory: the row draws the file from then on.
      path = await widget.ride.mediaFilePath(
        widget.ride.selected ?? '',
        asset,
      );
    } else if (ref.isNotEmpty) {
      url = ref;
    }
    if (!mounted || generation != _generation) return;
    setState(() {
      _bytes = bytes;
      _path = path;
      _url = url;
      _loading = false;
    });
  }

  static Future<Uint8List?> _decodeData(String ref) {
    return _decoding.putIfAbsent(ref, () async {
      try {
        return await compute(imageBytes, ref);
      } catch (_) {
        return null;
      } finally {
        // The entry is the future its callers await; removing it starts
        // nothing.
        // ignore: unawaited_futures
        _decoding.remove(ref);
      }
    });
  }

  Uint8List? _cachedBytes(String ref) {
    final bytes = _dataBytes.remove(ref);
    if (bytes != null) _dataBytes[ref] = bytes;
    return bytes;
  }

  void _rememberBytes(String ref, Uint8List bytes) {
    final old = _dataBytes.remove(ref);
    if (old != null) _dataBytesTotal -= old.length;
    _dataBytes[ref] = bytes;
    _dataBytesTotal += bytes.length;
    while (_dataBytes.length > 8 || _dataBytesTotal > _dataBytesBudget) {
      if (_dataBytes.length <= 1) break;
      final key = _dataBytes.keys.first;
      _dataBytesTotal -= _dataBytes.remove(key)!.length;
    }
  }

  Future<void> _open() async {
    await showImagePreview(context, bytes: _bytes, path: _path, url: _url);
  }

  /// A still box of exactly the reserved size: a spinner here would keep
  /// scheduling frames for every image in flight, and the list must not
  /// change height while it loads.
  Widget _placeholder(BuildContext context, double width, double height) {
    final theme = FluentTheme.of(context);
    return Container(
      width: width,
      height: height,
      decoration: BoxDecoration(
        color: theme.resources.controlFillColorSecondary.withValues(
          alpha: 0.35,
        ),
        borderRadius: BorderRadius.circular(6),
      ),
    );
  }

  /// The reserved box of an image that could not load: a quiet broken-image
  /// card, never a blank area with a stray caption in it.
  Widget _failed(BuildContext context, double width, double height) {
    final theme = FluentTheme.of(context);
    final alt = widget.alt.trim();
    return Container(
      width: width,
      height: height,
      decoration: BoxDecoration(
        color: theme.resources.controlFillColorSecondary.withValues(
          alpha: 0.25,
        ),
        borderRadius: BorderRadius.circular(6),
      ),
      child: Center(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            Icon(
              FluentIcons.picture,
              size: 22,
              color: theme.resources.textFillColorSecondary,
            ),
            if (alt.isNotEmpty && !templateText.hasMatch(alt))
              Padding(
                padding: const EdgeInsets.only(top: 6, left: 12, right: 12),
                child: Text(
                  alt,
                  maxLines: 2,
                  overflow: TextOverflow.ellipsis,
                  textAlign: TextAlign.center,
                  style: TextStyle(
                    fontStyle: FontStyle.italic,
                    fontSize: 12,
                    color: theme.resources.textFillColorSecondary,
                  ),
                ),
              ),
          ],
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final dpr = MediaQuery.devicePixelRatioOf(context);
    final side = widget.side;
    if (side != null) {
      return _box(
        context,
        width: side,
        height: side,
        fit: BoxFit.cover,
        dpr: dpr,
        grow: false,
      );
    }
    final maxHeight = MediaQuery.sizeOf(context).height * 0.7;
    return LayoutBuilder(
      builder: (context, constraints) {
        final width = constraints.maxWidth.isFinite
            ? constraints.maxWidth
            : MediaQuery.sizeOf(context).width;
        final height = math.min(width / _ratio, maxHeight);
        return _box(
          context,
          width: width,
          height: height,
          fit: BoxFit.contain,
          dpr: dpr,
          grow: true,
        );
      },
    );
  }

  /// The image in a box of `width` by `height`: cropped to fill it when it is
  /// an attachment's square slot, shown whole inside it otherwise.
  Widget _box(
    BuildContext context, {
    required double width,
    required double height,
    required BoxFit fit,
    required double dpr,
    required bool grow,
  }) {
    final bytes = _bytes;
    final path = _path;
    final url = _url;
    if (bytes == null && path == null && url == null) {
      // A reference that failed to resolve keeps its box too: collapsing
      // it to the alt text would change the row's height and the list
      // would move the reader's offset to compensate.
      return _loading
          ? _placeholder(context, width, height)
          : _failed(context, width, height);
    }
    final cacheWidth = math.max(1, (width * dpr).round());
    final boxWidth = grow ? double.infinity : width;
    final image = MediaPicture(
      bytes: bytes,
      path: path,
      url: url,
      width: boxWidth,
      height: height,
      fit: fit,
      cacheWidth: cacheWidth,
      placeholder: _placeholder(context, width, height),
      failed: _failed(context, width, height),
      framePlaceholder: true,
    );
    return MouseRegion(
      cursor: SystemMouseCursors.zoomIn,
      child: GestureDetector(
        onTap: _open,
        child: ClipRRect(
          borderRadius: BorderRadius.circular(6),
          child: SizedBox(width: boxWidth, height: height, child: image),
        ),
      ),
    );
  }
}
