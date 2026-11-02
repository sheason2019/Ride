import 'dart:io';

import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:media_kit/media_kit.dart';

import 'app/app.dart';
import 'app/window.dart';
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
  await initWindow();
  runApp(const RideApp());
}
