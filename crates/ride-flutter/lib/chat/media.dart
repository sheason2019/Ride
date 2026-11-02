import '../app_state.dart';

/// The path inside an `asset:` reference, or null when it names something
/// else.
String? assetPath(String ref) {
  const prefix = 'asset:';
  return ref.startsWith(prefix) ? ref.substring(prefix.length) : null;
}

/// A media handle's path a screen may draw: one the domain keeps under its
/// owner, with no template slot in it. Markdown encodes a slot's brackets.
bool isMediaPath(Ride ride, String path) {
  final value = path.trim();
  final lower = value.toLowerCase();
  if (lower.contains('%3c') || lower.contains('%3e')) return false;
  return !templateText.hasMatch(value) && ride.mediaOk(value);
}

/// Text that is only a template slot, such as `<图题>`, is not a caption.
final templateText = RegExp(r'^<[^<>]*>$');
