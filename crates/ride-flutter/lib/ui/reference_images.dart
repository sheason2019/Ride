import 'dart:convert';
import 'dart:typed_data';

import 'package:fluent_ui/fluent_ui.dart';

import '../app_state.dart';
import '../chat/media.dart';
import '../l10n/l10n.dart';
import 'image_preview.dart';
import 'media_picture.dart';

/// Reference images, as thumbnails; one opens whole when it is clicked.
class ReferenceImages extends StatelessWidget {
  const ReferenceImages({
    super.key,
    required this.ride,
    required this.owner,
    required this.urls,
  });

  final Ride ride;

  /// The conversation or Story whose media directory the handles name.
  final String owner;
  final List<String> urls;

  @override
  Widget build(BuildContext context) {
    return Wrap(
      spacing: 8,
      runSpacing: 8,
      children: [
        for (final url in urls)
          MediaThumb(ride: ride, owner: owner, url: url, size: 56),
      ],
    );
  }
}

/// A card's portrait, small and square: a missing one is a visible gray block.
class MediaAvatar extends StatelessWidget {
  const MediaAvatar({
    super.key,
    required this.ride,
    required this.owner,
    required this.url,
    this.size = 28,
  });

  final Ride ride;
  final String owner;
  final String url;
  final double size;

  @override
  Widget build(BuildContext context) {
    // A form entry hands its child a tight width; keep the avatar a square
    // instead of letting that constraint stretch it into a bar.
    return Align(
      alignment: AlignmentDirectional.centerStart,
      child: MediaThumb(
        ride: ride,
        owner: owner,
        url: url,
        size: size,
        radius: 4,
        placeholderIcon: FluentIcons.contact,
      ),
    );
  }
}

/// One media reference as a thumbnail, resolved on first display and opened
/// whole when clicked. A data URL decodes locally; an `asset:` handle is read
/// through the bridge.
class MediaThumb extends StatefulWidget {
  const MediaThumb({
    super.key,
    required this.ride,
    required this.owner,
    required this.url,
    this.size = 56,
    this.radius,
    this.placeholderIcon = FluentIcons.picture,
    this.preview = true,
  });

  final Ride ride;
  final String owner;
  final String url;
  final double size;
  final double? radius;
  final IconData placeholderIcon;

  /// Whether the thumbnail opens its preview, and carries the preview tooltip.
  /// A thumbnail used as a button or an avatar owns its own gesture instead.
  final bool preview;

  @override
  State<MediaThumb> createState() => _MediaThumbState();
}

class _MediaThumbState extends State<MediaThumb> {
  Uint8List? _bytes;
  String? _path;
  String? _url;
  bool _loading = true;

  @override
  void initState() {
    super.initState();
    _load();
  }

  @override
  void didUpdateWidget(MediaThumb oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.url != widget.url) _load();
  }

  Future<void> _load() async {
    final ref = widget.url.trim();
    _loading = true;
    Uint8List? bytes;
    String? path;
    String? url;
    if (assetPath(ref) case final asset?) {
      // Kept as a file under its owner's media directory, and drawn from it.
      path = await widget.ride.mediaFilePath(widget.owner, asset);
    } else if (ref.startsWith('data:')) {
      bytes = imageBytes(ref);
    } else if (ref.isNotEmpty) {
      url = ref;
    }
    if (!mounted) return;
    setState(() {
      _bytes = bytes;
      _path = path;
      _url = url;
      _loading = false;
    });
  }

  bool get _ready => _bytes != null || _path != null || _url != null;

  Future<void> _preview() async {
    await showImagePreview(context, bytes: _bytes, path: _path, url: _url);
  }

  @override
  Widget build(BuildContext context) {
    final theme = FluentTheme.of(context);
    final dpr = MediaQuery.devicePixelRatioOf(context);
    final bytes = _bytes;
    final path = _path;
    final url = _url;
    final gray = theme.brightness == Brightness.dark
        ? const Color(0xFF3D3D3D)
        : const Color(0xFFD4D4D4);
    final placeholder = ColoredBox(
      color: gray,
      child: Icon(
        widget.placeholderIcon,
        size: widget.size * 0.42,
        color: theme.resources.textFillColorSecondary,
      ),
    );
    final media = MediaPicture(
      bytes: bytes,
      path: path,
      url: url,
      fit: BoxFit.cover,
      cacheWidth: (widget.size * dpr).round(),
      cacheHeight: (widget.size * dpr).round(),
      placeholder: placeholder,
      failed: placeholder,
    );
    final thumb = MouseRegion(
      cursor: widget.preview
          ? (_ready ? SystemMouseCursors.zoomIn : SystemMouseCursors.basic)
          : SystemMouseCursors.basic,
      child: GestureDetector(
        onTap: widget.preview && _ready ? _preview : null,
        child: ClipRRect(
          borderRadius: BorderRadius.circular(widget.radius ?? 8),
          child: SizedBox(
            width: widget.size,
            height: widget.size,
            child: _loading && !_ready
                ? ColoredBox(
                    color: gray,
                    child: Center(
                      child: SizedBox(
                        width: widget.size * 0.35,
                        height: widget.size * 0.35,
                        child: const ProgressRing(strokeWidth: 1.5),
                      ),
                    ),
                  )
                : media,
          ),
        ),
      ),
    );
    if (!widget.preview) return thumb;
    return Tooltip(message: context.l10n.preview, child: thumb);
  }
}

/// The bytes of a data-URL image; none for a URL this app cannot read here.
Uint8List? imageBytes(String url) {
  final comma = url.indexOf(',');
  if (comma < 0) return null;
  try {
    return base64Decode(url.substring(comma + 1));
  } catch (_) {
    return null;
  }
}
