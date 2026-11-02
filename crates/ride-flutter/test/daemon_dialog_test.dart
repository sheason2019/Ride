import 'dart:async';

import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:ride_gui/app_state.dart';
import 'package:ride_gui/daemon_history.dart';
import 'package:ride_gui/dialogs/daemon_dialog.dart';
import 'package:ride_gui/l10n/l10n.dart';
import 'package:ride_gui/src/rust/api.dart' show Failure;

class _FakeRide extends Ride {
  _FakeRide(this.failure, {List<DaemonEntry> daemons = const []}) {
    this.daemons = daemons;
    remoteUrl = '';
    remoteToken = null;
  }

  final Failure? failure;
  final calls = <String>[];
  Completer<Failure?>? pending;

  @override
  Future<Failure?> switchTo(String url, String? secret) async {
    calls.add('$url|${secret ?? ''}');
    if (pending != null) return pending!.future;
    return failure;
  }

  @override
  Failure? removeDaemon(String url) {
    daemons = daemons.where((daemon) => daemon.url != url).toList();
    return null;
  }
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  Future<void> openList(WidgetTester tester, Ride ride) async {
    await tester.pumpWidget(
      FluentApp(
        locale: const Locale('en'),
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: Builder(
          builder: (context) => ScaffoldPage(
            content: FilledButton(
              onPressed: () => showDaemonDialog(context, ride),
              child: const Text('open'),
            ),
          ),
        ),
      ),
    );
    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();
  }

  Future<void> open(WidgetTester tester, Ride ride) async {
    await openList(tester, ride);
    await tester.tap(find.text('New connection…'));
    await tester.pumpAndSettle();
  }

  testWidgets('a failed switch keeps the form and says why', (tester) async {
    final ride = _FakeRide(const Failure(code: 'credential', message: ''));
    await open(tester, ride);

    await tester.enterText(
      find.byType(TextBox).first,
      'https://ride.example.com',
    );
    await tester.tap(find.text('connect'));
    await tester.pumpAndSettle();

    expect(ride.calls, ['https://ride.example.com|']);
    expect(
      find.text('The daemon could not authorize this client.'),
      findsOneWidget,
    );
    expect(find.text('Connect to a daemon'), findsOneWidget);
  });

  testWidgets('a successful switch takes the secret and closes', (
    tester,
  ) async {
    final ride = _FakeRide(null);
    await open(tester, ride);

    await tester.enterText(
      find.byType(TextBox).first,
      'https://ride.example.com',
    );
    await tester.enterText(find.byType(TextBox).last, 's3cret');
    await tester.tap(find.text('connect'));
    await tester.pumpAndSettle();

    expect(ride.calls, ['https://ride.example.com|s3cret']);
    expect(find.text('Connect to a daemon'), findsNothing);
  });

  testWidgets('a saved daemon switches without typing the secret', (
    tester,
  ) async {
    final ride = _FakeRide(
      null,
      daemons: [
        const DaemonEntry(
          url: 'https://saved.example',
          token: 'token',
        ),
      ],
    );
    await tester.pumpWidget(
      FluentApp(
        locale: const Locale('en'),
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: Builder(
          builder: (context) => ScaffoldPage(
            content: FilledButton(
              onPressed: () => showDaemonDialog(context, ride),
              child: const Text('open'),
            ),
          ),
        ),
      ),
    );
    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();

    await tester.tap(find.text('https://saved.example'));
    await tester.pumpAndSettle();

    expect(ride.calls, ['https://saved.example|']);
    expect(find.text('Connect to a daemon'), findsNothing);
  });

  testWidgets('a history entry can be forgotten', (tester) async {
    final ride = _FakeRide(
      null,
      daemons: [
        const DaemonEntry(
          url: 'https://saved.example',
        ),
      ],
    );
    await tester.pumpWidget(
      FluentApp(
        locale: const Locale('en'),
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: Builder(
          builder: (context) => ScaffoldPage(
            content: FilledButton(
              onPressed: () => showDaemonDialog(context, ride),
              child: const Text('open'),
            ),
          ),
        ),
      ),
    );
    await tester.tap(find.text('open'));
    await tester.pumpAndSettle();

    await tester.tap(find.byIcon(FluentIcons.delete));
    await tester.pumpAndSettle();

    expect(find.text('https://saved.example'), findsNothing);
    expect(ride.daemons, isEmpty);
  });

  testWidgets('the connect button keeps its size while busy', (tester) async {
    final pending = Completer<Failure?>();
    final ride = _FakeRide(null)..pending = pending;
    await open(tester, ride);
    await tester.enterText(
      find.byType(TextBox).first,
      'https://ride.example.com',
    );
    final before = tester.getSize(find.widgetWithText(FilledButton, 'connect'));

    await tester.tap(find.text('connect'));
    await tester.pump();

    expect(
      tester.getSize(find.widgetWithText(FilledButton, 'connect')),
      before,
    );

    pending.complete(null);
    await tester.pumpAndSettle();
  });

  testWidgets('the current daemon uses the selected tile style', (
    tester,
  ) async {
    final ride = _FakeRide(null);
    await openList(tester, ride);

    final tiles = tester.widgetList<ListTile>(find.byType(ListTile)).toList();
    expect(tiles.first.selected, isTrue);
    expect(tiles.skip(1).every((tile) => !tile.selected), isTrue);
    expect(find.byIcon(FluentIcons.check_mark), findsNothing);
  });

  testWidgets('the switching spinner stays square', (tester) async {
    final pending = Completer<Failure?>();
    final ride = _FakeRide(
      null,
      daemons: [
        const DaemonEntry(
          url: 'https://saved.example',
          token: 'token',
        ),
      ],
    )..pending = pending;
    await openList(tester, ride);

    await tester.tap(find.text('https://saved.example'));
    await tester.pump();

    final spinner = tester.getSize(find.byType(ProgressRing));
    expect(spinner.width, 16);
    expect(spinner.height, 16);

    await tester.tap(find.text('New connection…'));
    await tester.pump();
    expect(find.byType(TextBox), findsNothing);
    expect(ride.calls, ['https://saved.example|']);

    pending.complete(null);
    await tester.pumpAndSettle();
  });
}
