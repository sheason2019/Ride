import 'dart:async';

import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter/services.dart';
import 'package:window_manager/window_manager.dart';

import '../app_state.dart';
import '../dialogs/daemon_dialog.dart';
import '../errors.dart';
import '../l10n/l10n.dart';
import '../theme.dart';
import '../ui/failure_view.dart';
import '../ui/title_bar.dart';
import 'engine_bootstrap.dart';
import 'resume.dart';
import 'router.dart';
import 'window.dart';

class RideApp extends StatefulWidget {
  const RideApp({super.key});

  @override
  State<RideApp> createState() => _RideAppState();
}

class _RideAppState extends State<RideApp>
    with WidgetsBindingObserver, WindowListener {
  final ride = Ride();
  late final _resume = Resume(redial: ride.reconnect);
  late final _router = rideRouter(ride);

  /// The mode the window's brightness was last set from: a cache of the
  /// native call, not a copy of the preference.
  String? _syncedChrome;
  final _fullscreen = ValueNotifier(false);
  late final Listenable _titleBarChrome = Listenable.merge([
    _fullscreen,
    leavingFullscreen,
  ]);

  @override
  void initState() {
    super.initState();
    // Hot reload does not re-run main(), and one touch/stylus event parks
    // Flutter in touch highlight mode, where Fluent's HoverButton (Button,
    // ListTile, menu items) never reports hover.
    FocusManager.instance.highlightStrategy =
        FocusHighlightStrategy.alwaysTraditional;
    WidgetsBinding.instance.addObserver(this);
    if (hasTitleBar) {
      windowManager.addListener(this);
      unawaited(
        windowManager.isFullScreen().then((fullscreen) {
          if (mounted) _fullscreen.value = fullscreen;
        }),
      );
    }
    ride.addListener(_syncWindowBrightness);
    _syncWindowBrightness();
    ride.boot();
  }

  @override
  void didChangePlatformBrightness() {
    if (ride.themeMode == 'system') _syncWindowBrightness();
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    _resume.take(state);
  }

  Widget _titleBar(BuildContext context) => AnimatedBuilder(
    animation: _titleBarChrome,
    builder: (context, _) => RideTitleBar(
      ride: ride,
      fullscreen: _fullscreen.value,
      maskTrafficLights: leavingFullscreen.value,
    ),
  );

  void _syncWindowBrightness() {
    final theme = ride.themeMode;
    final system =
        WidgetsBinding.instance.platformDispatcher.platformBrightness;
    final brightness = switch (theme) {
      'light' => Brightness.light,
      'dark' => Brightness.dark,
      _ => system,
    };
    final key = theme == 'system' ? 'system:${system.name}' : theme;
    if (_syncedChrome == key) return;
    _syncedChrome = key;
    final dark = brightness == Brightness.dark;
    SystemChrome.setSystemUIOverlayStyle(
      SystemUiOverlayStyle(
        statusBarColor: Colors.transparent,
        statusBarIconBrightness: dark ? Brightness.light : Brightness.dark,
        statusBarBrightness: brightness,
        systemNavigationBarColor: Colors.transparent,
        systemNavigationBarIconBrightness: dark
            ? Brightness.light
            : Brightness.dark,
        systemNavigationBarDividerColor: Colors.transparent,
      ),
    );
    unawaited(setWindowBrightness(brightness));
  }

  @override
  void onWindowEnterFullScreen() => _fullscreen.value = true;

  @override
  void onWindowLeaveFullScreen() => _fullscreen.value = false;

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    if (hasTitleBar) windowManager.removeListener(this);
    _fullscreen.dispose();
    _router.dispose();
    ride.removeListener(_syncWindowBrightness);
    ride.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: ride,
      builder: (context, _) => FluentApp.router(
        title: 'Ride',
        locale: ride.localeOverride,
        supportedLocales: AppLocalizations.supportedLocales,
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        debugShowCheckedModeBanner: false,
        themeMode: switch (ride.themeMode) {
          'light' => ThemeMode.light,
          'dark' => ThemeMode.dark,
          _ => ThemeMode.system,
        },
        theme: rideLightTheme,
        darkTheme: rideDarkTheme,
        routerConfig: _router,
        builder: (context, child) => ColoredBox(
          color: FluentTheme.of(context).chromeColor,
          child: SafeArea(
            child: CallbackShortcuts(
              bindings: {
                const SingleActivator(LogicalKeyboardKey.keyB, control: true):
                    () => reportFailure(context, ride.toggleSidebar()),
                const SingleActivator(LogicalKeyboardKey.keyB, meta: true):
                    () => reportFailure(context, ride.toggleSidebar()),
                const SingleActivator(
                  LogicalKeyboardKey.bracketLeft,
                  meta: true,
                ): () {
                  if (_router.canPop()) _router.pop();
                },
              },
              child: Focus(
                autofocus: true,
                child: AnimatedBuilder(
                  animation: ride,
                  builder: (context, _) => ScaffoldPage(
                    padding: EdgeInsets.zero,
                    // Android resizes the view for the keyboard; adding viewInsets
                    // again here would count the keyboard height twice.
                    resizeToAvoidBottomInset: false,
                    content: Column(
                      children: [
                        // Window chrome sits above the Navigator: pages, dialogs
                        // and previews open below it and can never cover it.
                        // A video in fullscreen owns the screen, so the bar
                        // steps aside for it.
                        if (hasTitleBar)
                          ValueListenableBuilder<bool>(
                            valueListenable: videoFullscreen,
                            builder: (context, full, _) => full
                                ? const SizedBox.shrink()
                                : _titleBar(context),
                          ),
                        Expanded(
                          // A daemon that stopped answering does not take the
                          // screen with it: the listings and every conversation
                          // this client kept stay readable, and each stream
                          // reopens on its own.
                          child: !ride.ready
                              ? BootScreen(ride: ride)
                              : !ride.engineReady
                              ? EngineBootstrapScreen(ride: ride)
                              : child ?? const SizedBox(),
                        ),
                      ],
                    ),
                  ),
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }
}

class BootScreen extends StatelessWidget {
  const BootScreen({super.key, required this.ride});

  final Ride ride;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    return Center(
      child: SingleChildScrollView(
        padding: const EdgeInsets.all(24),
        child: Center(
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 560),
            child: Column(
              mainAxisSize: MainAxisSize.min,
              children: [
                if (ride.error == null)
                  const SizedBox(
                    width: 28,
                    height: 28,
                    child: ProgressRing(strokeWidth: 2),
                  ),
                const SizedBox(height: 20),
                Text(
                  ride.error == null
                      ? l10n.startingRide
                      : l10n.daemonStartFailed,
                  style: const TextStyle(fontSize: 15),
                ),
                if (ride.error != null) ...[
                  const SizedBox(height: 8),
                  Text(
                    failureSummary(context, ride.error!),
                    style: TextStyle(
                      fontSize: 13,
                      color: FluentTheme.of(context)
                          .resources
                          .textFillColorSecondary,
                    ),
                  ),
                  const SizedBox(height: 12),
                  FailureDetailsView(
                    details: failureDetails(ride.error!),
                    daemonUrl: ride.url.isEmpty ? null : ride.url,
                  ),
                  const SizedBox(height: 16),
                  Row(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      FilledButton(
                        onPressed: ride.boot,
                        child: Text(l10n.retry),
                      ),
                      const SizedBox(width: 8),
                      OutlinedButton(
                        onPressed: () => showDaemonDialog(context, ride),
                        child: Text(l10n.connectToDaemon),
                      ),
                    ],
                  ),
                ],
              ],
            ),
          ),
        ),
      ),
    );
  }
}
