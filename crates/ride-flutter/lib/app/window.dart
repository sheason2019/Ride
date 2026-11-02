import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:window_manager/window_manager.dart';

import '../theme.dart';

/// The caption button the cursor is over, reported by the native runner.
final captionHover = ValueNotifier<String?>(null);

/// Whether the window is mid-way out of native fullscreen. macOS brings the
/// traffic lights back before the transition ends, so the bar masks their
/// corner from this point on.
final leavingFullscreen = ValueNotifier(false);

/// Whether a video holds the screen: the app's own title bar gives way to
/// it, and the window itself goes fullscreen on a desktop.
final videoFullscreen = ValueNotifier(false);

/// Whether the app draws its own window bar above the workspace: a desktop
/// window, not the web or a phone.
bool get hasTitleBar =>
    !kIsWeb && (Platform.isWindows || Platform.isLinux || Platform.isMacOS);

/// The bar's height: overlays that belong to a page start below it.
const rideTitleBarHeight = 34.0;

Future<void> initWindow() async {
  const channel = MethodChannel('ride/window');
  channel.setMethodCallHandler((call) async {
    switch (call.method) {
      case 'captionHover':
        captionHover.value = call.arguments as String?;
      case 'fullscreenWillExit':
        leavingFullscreen.value = true;
      case 'fullscreenDidExit' || 'fullscreenWillEnter':
        leavingFullscreen.value = false;
    }
  });
  if (!hasTitleBar) return;
  await windowManager.ensureInitialized();
  const options = WindowOptions(
    size: Size(1280, 820),
    minimumSize: Size(narrowLayoutWidth, 520),
    center: true,
    title: 'Ride',
    titleBarStyle: TitleBarStyle.hidden,
  );
  await windowManager.waitUntilReadyToShow(options, () async {
    await windowManager.show();
    await windowManager.focus();
  });
}

Future<void> toggleMaximize() async {
  if (await windowManager.isMaximized()) {
    await windowManager.unmaximize();
  } else {
    await windowManager.maximize();
  }
}

/// Lets the native frame follow the app's light or dark appearance.
Future<void> setWindowBrightness(Brightness brightness) async {
  if (!hasTitleBar) return;
  try {
    await windowManager.setBrightness(brightness);
  } catch (_) {}
}

/// A video takes the screen: its title bar goes, and the window follows it
/// into native fullscreen on a desktop. The player's own route is already
/// above the page; this only gives it the whole window.
Future<void> enterVideoFullscreen() async {
  videoFullscreen.value = true;
  if (!hasTitleBar) {
    await SystemChrome.setEnabledSystemUIMode(SystemUiMode.immersiveSticky);
    return;
  }
  try {
    await windowManager.setFullScreen(true);
  } catch (_) {}
}

Future<void> exitVideoFullscreen() async {
  if (!hasTitleBar) {
    await SystemChrome.setEnabledSystemUIMode(
      SystemUiMode.manual,
      overlays: SystemUiOverlay.values,
    );
  } else {
    try {
      await windowManager.setFullScreen(false);
    } catch (_) {}
  }
  videoFullscreen.value = false;
}

Future<void> startWindowDrag() => windowManager.startDragging();

Future<void> minimizeWindow() => windowManager.minimize();

Future<void> closeWindow() => windowManager.close();
