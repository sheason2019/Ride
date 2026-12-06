part of 'app_state.dart';

/// The code-bundle actions a screen takes, beside the listing the daemon
/// pushes into [Ride.bundles].
///
/// Kept in a part so `app_state.dart` stays under the size this project keeps
/// a file at: the state is a field there, and every call about it is here.
extension BundleCommands on Ride {
  /// Reads the bundle listing again. The daemon also pushes it whenever
  /// anything changes, so this is what a screen asks on open, not per action.
  Future<void> refreshBundles() async {
    final reply = await send(const {'type': 'bundles_list'});
    bundles = _list(reply['bundles']);
    bundlesReady = true;
    announce();
  }

  /// Installs a code bundle from its zip bytes; the report says what it
  /// brought, and `pending` names what still waits for approval.
  Future<Map<String, dynamic>> installCodeBundle(
    Uint8List bytes, {
    List<String> approve = const [],
  }) async {
    final raw = await _liveGui().installCodeBundle(zip: bytes, approve: approve);
    if (raw.isEmpty) return {};
    final reply = (jsonDecode(raw) as Map).cast<String, dynamic>();
    return (reply['report'] as Map?)?.cast<String, dynamic>() ?? reply;
  }

  /// Installs a code bundle from a remote HTTPS URL or GitHub repo spec.
  Future<Map<String, dynamic>> installCodeBundleUrl(
    String spec, {
    List<String> approve = const [],
  }) async {
    final reply = await send({
      'type': 'bundle_install_url',
      'spec': spec,
      if (approve.isNotEmpty) 'approve': approve,
    });
    return (reply['report'] as Map?)?.cast<String, dynamic>() ?? reply;
  }

  /// Upgrades an installed bundle from its recorded remote source.
  Future<Map<String, dynamic>> upgradeBundle(
    String name, {
    List<String> approve = const [],
  }) async {
    final reply = await send({
      'type': 'bundle_upgrade',
      'name': name,
      if (approve.isNotEmpty) 'approve': approve,
    });
    return (reply['report'] as Map?)?.cast<String, dynamic>() ?? reply;
  }

  /// Switches an installed bundle on or off. Enabling one with pending
  /// permissions hands them over in the same call: no zip is sent again.
  Future<Map<String, dynamic>> setBundleEnabled(
    String name, {
    required bool enabled,
    List<String> approve = const [],
  }) async {
    final reply = await send({
      'type': enabled ? 'bundle_enable' : 'bundle_disable',
      'name': name,
      if (approve.isNotEmpty) 'approve': approve,
    });
    return (reply['report'] as Map?)?.cast<String, dynamic>() ?? reply;
  }

  /// Removes a bundle's code, taking its `data/` only when [purge].
  Future<void> removeBundle(String name, {bool purge = false}) async {
    await send({'type': 'bundle_remove', 'name': name, 'purge': purge});
  }
}
