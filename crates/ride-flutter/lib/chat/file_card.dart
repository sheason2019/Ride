import 'dart:io';

import 'package:file_selector/file_selector.dart';
import 'package:fluent_ui/fluent_ui.dart';

import '../app_state.dart';
import '../errors.dart';
import '../l10n/l10n.dart';
import 'media.dart';

/// A file an answer offers, as an attachment card: its kind, its name, its
/// size, and a press that fetches it from the daemon's media and saves it
/// where the reader chooses.
class FileCard extends StatefulWidget {
  const FileCard({
    super.key,
    required this.ride,
    required this.url,
    required this.name,
    this.size,
  });

  final Ride ride;
  final String url;
  final String name;
  final int? size;

  @override
  State<FileCard> createState() => _FileCardState();
}

class _FileCardState extends State<FileCard> {
  bool _saving = false;

  /// The bytes arrive as a file the client keeps: fetched once from the
  /// daemon's media and copied to the path the reader picks.
  Future<void> _save() async {
    if (_saving) return;
    final asset = assetPath(widget.url.trim());
    if (asset == null) return;
    setState(() => _saving = true);
    try {
      final kept = await widget.ride.mediaFilePath(
        widget.ride.selected ?? '',
        asset,
      );
      if (kept == null) {
        if (mounted) await _missing();
        return;
      }
      final target = await getSaveLocation(suggestedName: widget.name);
      if (target == null) return;
      await File(kept).copy(target.path);
      if (!mounted) return;
      final l10n = context.l10n;
      await displayInfoBar(
        context,
        builder: (context, close) => ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 460),
          child: InfoBar(
            title: Text(widget.name),
            content: Text(l10n.attachmentSavedTo(target.path)),
            severity: InfoBarSeverity.success,
            onClose: close,
          ),
        ),
      );
    } catch (error) {
      if (mounted) await showFailureDialog(context, error);
    } finally {
      if (mounted) setState(() => _saving = false);
    }
  }

  /// Offline, or the file is gone from the daemon: the card stays, and a
  /// press tries again.
  Future<void> _missing() async {
    final l10n = context.l10n;
    await displayInfoBar(
      context,
      builder: (context, close) => InfoBar(
        title: Text(widget.name),
        content: Text(l10n.attachmentDownloadFailed),
        severity: InfoBarSeverity.error,
        onClose: close,
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final theme = FluentTheme.of(context);
    final muted = theme.resources.textFillColorSecondary;
    final size = widget.size;
    return MouseRegion(
      cursor: SystemMouseCursors.click,
      child: GestureDetector(
        onTap: _save,
        child: Container(
          constraints: const BoxConstraints(maxWidth: 360),
          padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
          decoration: BoxDecoration(
            color: theme.resources.cardBackgroundFillColorSecondary,
            border: Border.all(
              color: theme.resources.surfaceStrokeColorDefault,
            ),
            borderRadius: BorderRadius.circular(6),
          ),
          child: Row(
            children: [
              Icon(_iconOf(widget.name), size: 22, color: muted),
              const SizedBox(width: 10),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      widget.name,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: const TextStyle(
                        fontSize: 12.5,
                        fontWeight: FontWeight.w600,
                      ),
                    ),
                    if (size != null)
                      Text(
                        formatBytes(size),
                        style: TextStyle(fontSize: 11.5, color: muted),
                      ),
                  ],
                ),
              ),
              const SizedBox(width: 10),
              _saving
                  ? const SizedBox(
                      width: 16,
                      height: 16,
                      child: ProgressRing(strokeWidth: 2),
                    )
                  : Tooltip(
                      message: context.l10n.attachmentSave,
                      child: Icon(FluentIcons.download, size: 16, color: muted),
                    ),
            ],
          ),
        ),
      ),
    );
  }
}

/// The picture a file's name suggests, as the card's icon.
IconData _iconOf(String name) {
  final extension = name.contains('.')
      ? name.substring(name.lastIndexOf('.') + 1).toLowerCase()
      : '';
  return switch (extension) {
    'png' || 'jpg' || 'jpeg' || 'gif' || 'webp' => FluentIcons.picture,
    'mp4' || 'mov' || 'webm' || 'mkv' => FluentIcons.video,
    'zip' || 'rar' || '7z' || 'tar' || 'gz' => FluentIcons.archive,
    'rs' ||
    'dart' ||
    'py' ||
    'js' ||
    'ts' ||
    'json' ||
    'yaml' ||
    'toml' => FluentIcons.code,
    _ => FluentIcons.page,
  };
}

/// How many bytes a file holds, as a person reads them.
String formatBytes(int bytes) {
  double size = bytes.toDouble();
  for (final unit in ['B', 'KB', 'MB', 'GB', 'TB']) {
    if (size < 1024 || unit == 'TB') {
      return unit == 'B' || size < 10
          ? '${size.toStringAsFixed(0)} $unit'
          : '${size.toStringAsFixed(1)} $unit';
    }
    size /= 1024;
  }
  return '$bytes B';
}
