import 'dart:async';
import 'dart:math' as math;

import 'package:fluent_ui/fluent_ui.dart';
import 'package:media_kit/media_kit.dart';
import 'package:media_kit_video/media_kit_video.dart';

import '../app/window.dart';
import '../app_state.dart';
import 'media.dart';

/// A video in the chat: its own box until the reader plays it, then one
/// player with the standard controls, fullscreen among them. The file comes
/// from the client's media cache; a video is never held in memory.
class ChatVideo extends StatefulWidget {
  const ChatVideo({super.key, required this.ride, required this.url});

  final Ride ride;
  final String url;

  @override
  State<ChatVideo> createState() => _ChatVideoState();
}

class _ChatVideoState extends State<ChatVideo> {
  /// Every video whose player is open, and the one that is playing: a chat
  /// full of videos keeps their first frames ready, but only one voice.
  static final Set<_ChatVideoState> _open = {};
  static _ChatVideoState? _playing;

  /// The video whose fullscreen route is open: its row leaving the list
  /// takes the window back out with it.
  static _ChatVideoState? _fullscreenOwner;

  Player? _player;
  VideoController? _controller;
  StreamSubscription<bool>? _playingSub;
  bool _loading = false;

  @override
  void initState() {
    super.initState();
    unawaited(_prepare());
  }

  @override
  void dispose() {
    _open.remove(this);
    if (identical(_playing, this)) _playing = null;
    if (identical(_fullscreenOwner, this)) {
      _fullscreenOwner = null;
      unawaited(exitVideoFullscreen());
    }
    unawaited(_playingSub?.cancel());
    _player?.dispose();
    super.dispose();
  }

  /// Loads the video and holds it at its first frame, paused: the frame is
  /// the cover, and playing starts from a picture already on screen.
  Future<void> _prepare() async {
    if (_loading || _controller != null) return;
    final ref = widget.url.trim();
    final asset = assetPath(ref);
    if (asset == null) return;
    setState(() => _loading = true);
    final file = await widget.ride.mediaFilePath(
      widget.ride.selected ?? '',
      asset,
    );
    if (!mounted) return;
    if (file == null) {
      // Offline, or the file is gone: the play button stays, and a press
      // tries again.
      setState(() => _loading = false);
      return;
    }
    final player = Player();
    final controller = VideoController(player);
    _player = player;
    _controller = controller;
    _open.add(this);
    _playingSub = player.stream.playing.listen((playing) {
      if (!playing) return;
      for (final other in _open) {
        if (other != this) unawaited(other._player?.pause());
      }
      _playing = this;
    });
    try {
      await player.open(Media(file), play: false);
    } catch (_) {
      // A file the player cannot open goes back to its play button.
      _open.remove(this);
      unawaited(_playingSub?.cancel());
      _playingSub = null;
      unawaited(_player?.dispose());
      _player = null;
      _controller = null;
    }
    if (mounted) setState(() => _loading = false);
  }

  @override
  Widget build(BuildContext context) {
    final theme = FluentTheme.of(context);
    final maxHeight = MediaQuery.sizeOf(context).height * 0.7;
    return LayoutBuilder(
      builder: (context, constraints) {
        final width = constraints.maxWidth.isFinite
            ? constraints.maxWidth
            : MediaQuery.sizeOf(context).width;
        final height = math.min(width * 9 / 16, maxHeight);
        final controller = _controller;
        return MouseRegion(
          cursor: controller == null
              ? SystemMouseCursors.click
              : SystemMouseCursors.basic,
          child: GestureDetector(
            onTap: controller == null ? _prepare : null,
            child: ClipRRect(
              borderRadius: BorderRadius.circular(6),
              child: SizedBox(
                width: width,
                height: height,
                child: controller != null
                    // Desktop gets hover controls, mobile its own: the same
                    // choice the platform's players make.
                    ? Video(
                        controller: controller,
                        controls: AdaptiveVideoControls,
                        onEnterFullscreen: () {
                          _fullscreenOwner = this;
                          return enterVideoFullscreen();
                        },
                        onExitFullscreen: () {
                          if (identical(_fullscreenOwner, this)) {
                            _fullscreenOwner = null;
                          }
                          return exitVideoFullscreen();
                        },
                      )
                    : _placeholder(theme),
              ),
            ),
          ),
        );
      },
    );
  }

  /// Before the first load there is no frame yet: a quiet box, and the play
  /// button. Once the player is opened, its first frame is the picture.
  Widget _placeholder(FluentThemeData theme) {
    return ColoredBox(
      color: theme.resources.controlFillColorSecondary.withValues(alpha: 0.35),
      child: Center(
        child: _loading
            ? const SizedBox(
                width: 22,
                height: 22,
                child: ProgressRing(strokeWidth: 2),
              )
            : Container(
                width: 44,
                height: 44,
                decoration: BoxDecoration(
                  color: theme.resources.controlFillColorDefault,
                  shape: BoxShape.circle,
                ),
                child: const Icon(FluentIcons.play_solid, size: 18),
              ),
      ),
    );
  }
}
