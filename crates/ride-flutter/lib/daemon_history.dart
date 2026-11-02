import 'dart:convert';

/// One daemon this client has connected to: where it is, the token it was
/// issued, and when it was last used. The history, its order and the token
/// it keeps are the bridge's; this is the shape a screen reads.
class DaemonEntry {
  const DaemonEntry({required this.url, this.token});

  final String url;
  final String? token;

  static DaemonEntry fromJson(Map<String, dynamic> raw) {
    final token = raw['token'] as String;
    return DaemonEntry(
      url: raw['url'] as String,
      token: token.isEmpty ? null : token,
    );
  }

  /// The history the bridge answers with (a JSON line, or the value a
  /// preferences load carries), as the rows a screen lists.
  static List<DaemonEntry> listOf(Object raw) {
    final decoded = raw is String ? jsonDecode(raw) : raw;
    return [
      for (final item in decoded as List)
        DaemonEntry.fromJson((item as Map).cast<String, dynamic>()),
    ];
  }
}
