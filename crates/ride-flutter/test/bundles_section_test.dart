import 'dart:convert';

import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:ride_gui/app_state.dart';
import 'package:ride_gui/l10n/l10n.dart';
import 'package:ride_gui/settings/bundles_section.dart';

Map<String, dynamic> bundle({
  String name = 'hello-bundle',
  String version = '0.1.0',
  bool enabled = true,
  List<String> pending = const [],
  List<String> approved = const [],
  List<String> modules = const ['hello-bundle'],
  String? lastError,
}) {
  return {
    'name': name,
    'version': version,
    'enabled': enabled,
    'declared': [...approved, ...pending],
    'approved': approved,
    'pending': pending,
    'modules': modules,
    'order': 1,
    'source': {'kind': 'binary'},
    'installed_at': '2026-11-23T10:00:00Z',
    'last_error': lastError,
  };
}

/// The section as the settings page draws it, over a ride holding [list].
Future<Ride> pumpSection(
  WidgetTester tester,
  List<Map<String, dynamic>> list,
) async {
  final ride = Ride()..stubCommands();
  ride.handleEvent(jsonEncode({'type': 'bundles', 'data': list}));
  await tester.pumpWidget(
    FluentApp(
      locale: const Locale('en'),
      localizationsDelegates: AppLocalizations.localizationsDelegates,
      supportedLocales: AppLocalizations.supportedLocales,
      home: ScaffoldPage(
        padding: EdgeInsets.zero,
        content: SingleChildScrollView(child: BundlesSection(ride: ride)),
      ),
    ),
  );
  await tester.pumpAndSettle();
  return ride;
}

void main() {
  testWidgets('the listing shows each bundle with its state', (tester) async {
    await pumpSection(tester, [
      bundle(),
      bundle(name: 'quiet', version: '2.0.0', enabled: false),
    ]);

    expect(find.text('Bundles'), findsOneWidget);
    expect(find.text('hello-bundle'), findsOneWidget);
    expect(find.text('v0.1.0'), findsOneWidget);
    expect(find.text('running'), findsOneWidget);
    expect(find.text('disabled'), findsOneWidget);
  });

  testWidgets('an empty listing offers the install action', (tester) async {
    await pumpSection(tester, const []);
    expect(
      find.text('No code bundles are installed yet.'),
      findsOneWidget,
    );
    expect(find.text('Install bundle…'), findsNWidgets(2));
  });

  testWidgets('opening a card shows its modules and permissions', (
    tester,
  ) async {
    await pumpSection(tester, [
      bundle(approved: ['host_env'], modules: ['engine', 'workspace']),
    ]);

    await tester.tap(find.text('hello-bundle'));
    await tester.pumpAndSettle();

    expect(find.text('Modules'), findsOneWidget);
    expect(find.text('engine'), findsOneWidget);
    expect(find.text('workspace'), findsOneWidget);
    expect(find.text('Approved permissions'), findsOneWidget);
    expect(find.text('host_env'), findsOneWidget);
    expect(find.text('Read host environment variables'), findsOneWidget);
  });

  testWidgets('a pending permission is approved and enables in one dialog', (
    tester,
  ) async {
    final ride = await pumpSection(tester, [
      bundle(enabled: false, pending: ['host_fs']),
    ]);
    final commands = <Map<String, dynamic>>[];
    ride.commandStub = (command) async {
      commands.add(command);
      return const {};
    };

    await tester.tap(find.text('Approve'));
    await tester.pumpAndSettle();
    expect(find.text('Approve hello-bundle'), findsOneWidget);
    expect(
      find.text(
        'Read and write the host filesystem (the real root, as /host)',
      ),
      findsOneWidget,
    );

    await tester.tap(find.text('Approve and enable'));
    await tester.pumpAndSettle();

    expect(commands, hasLength(1));
    expect(commands.single['type'], 'bundle_enable');
    expect(commands.single['name'], 'hello-bundle');
    expect(commands.single['approve'], ['host_fs']);
  });

  testWidgets('the switch asks the daemon to switch a bundle off', (
    tester,
  ) async {
    final ride = await pumpSection(tester, [bundle()]);
    final commands = <Map<String, dynamic>>[];
    ride.commandStub = (command) async {
      commands.add(command);
      return const {};
    };

    await tester.tap(find.byType(ToggleSwitch));
    await tester.pumpAndSettle();

    expect(commands.single['type'], 'bundle_disable');
    expect(find.text('hello-bundle is now off'), findsOneWidget);
  });

  testWidgets('removing offers purging the data and then asks for it', (
    tester,
  ) async {
    final ride = await pumpSection(tester, [bundle()]);
    final commands = <Map<String, dynamic>>[];
    ride.commandStub = (command) async {
      commands.add(command);
      return const {};
    };

    await tester.tap(find.byIcon(FluentIcons.delete));
    await tester.pumpAndSettle();
    expect(find.text('Remove hello-bundle'), findsOneWidget);
    await tester.tap(find.text('Also delete its data'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Remove'));
    await tester.pumpAndSettle();

    expect(commands.single['type'], 'bundle_remove');
    expect(commands.single['purge'], isTrue);
    expect(find.text('hello-bundle was removed'), findsOneWidget);
  });

  testWidgets('switching the engine off asks twice', (tester) async {
    final ride = await pumpSection(tester, [bundle(name: 'ride-std')]);
    final commands = <Map<String, dynamic>>[];
    ride.commandStub = (command) async {
      commands.add(command);
      return const {};
    };

    await tester.tap(find.byType(ToggleSwitch));
    await tester.pumpAndSettle();
    expect(find.text('Switch the engine off?'), findsOneWidget);
    expect(commands, isEmpty, reason: 'nothing happens before the confirmation');

    await tester.tap(find.text('Disable'));
    await tester.pumpAndSettle();
    expect(commands.single['type'], 'bundle_disable');
  });

  testWidgets('a bundle that failed to start says why', (tester) async {
    await pumpSection(tester, [
      bundle(enabled: false, lastError: 'init failed: no such file'),
    ]);
    expect(find.text('error'), findsOneWidget);

    await tester.tap(find.text('hello-bundle'));
    await tester.pumpAndSettle();
    expect(find.text('init failed: no such file'), findsOneWidget);
  });
}
