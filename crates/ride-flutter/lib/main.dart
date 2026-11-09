import 'dart:io';

import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:media_kit/media_kit.dart';

import 'app/app.dart';
import 'app/window.dart';
import 'src/rust/api.dart' as rust;
import 'src/rust/frb_generated.dart';

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  MediaKit.ensureInitialized();
  // CocoaPods names the embedded framework after the plugin package, while
  // FRB looks for the Rust crate's name.
  await RustLib.init(
    externalLibrary: Platform.isMacOS
        ? ExternalLibrary.open('ride_gui_ffi.framework/ride_gui_ffi')
        : null,
  );
  await declareMachine();
  await initWindow();
  runApp(const RideApp());
}

/// Says what the platform's own API calls this machine, before any daemon
/// connection opens.
///
/// A desktop system keeps its identifier in a file the Rust side reads on
/// its own; a phone keeps `ANDROID_ID` behind its framework, where only this
/// shell can read it. It is stable for as long as this app stays installed,
/// which is all a machine is — machines live in memory, so a reinstall is
/// simply a new one.
Future<void> declareMachine() async {
  if (!Platform.isAndroid) {
    return;
  }
  try {
    final id = await const MethodChannel('dev.ride/machine')
        .invokeMethod<String>('getMachineId');
    if (id != null && id.trim().isNotEmpty) {
      rust.declareMachine(identifier: id);
    }
  } on PlatformException {
    // Without an identifier the client stands as its own machine, named by
    // its connection id — a viewer of what others run, never a call's target.
  }
}
