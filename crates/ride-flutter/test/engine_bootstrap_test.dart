import 'dart:convert';

import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:ride_gui/app/engine_bootstrap.dart';
import 'package:ride_gui/app_state.dart';
import 'package:ride_gui/l10n/l10n.dart';
import 'package:ride_gui/settings/bundles_section.dart';

Widget _wrap(Widget child) {
  return FluentApp(
    locale: const Locale('en'),
    localizationsDelegates: AppLocalizations.localizationsDelegates,
    supportedLocales: AppLocalizations.supportedLocales,
    home: ScaffoldPage(
      padding: EdgeInsets.zero,
      content: child,
    ),
  );
}

void main() {
  testWidgets('bootstrap screen submits a remote bundle spec', (tester) async {
    final ride = Ride()..stubCommands();
    final commands = <Map<String, dynamic>>[];
    ride.commandStub = (command) async {
      commands.add(command);
      return {
        'report': {
          'name': 'ride-std',
          'version': '0.2.0',
          'installed': true,
          'enabled': true,
          'pending': const <String>[],
          'warnings': const <String>[],
        },
      };
    };

    await tester.pumpWidget(_wrap(EngineBootstrapScreen(ride: ride)));
    await tester.pumpAndSettle();

    expect(find.text('Install Ride engine'), findsOneWidget);
    await tester.enterText(find.byType(TextBox), 'owner/ride@v0.2.0');
    await tester.pump();
    await tester.tap(find.text('Install'));
    await tester.pumpAndSettle();

    expect(commands, hasLength(1));
    expect(commands.single['type'], 'bundle_install_url');
    expect(commands.single['spec'], 'owner/ride@v0.2.0');
  });

  testWidgets('remote bundle card shows source and triggers upgrade', (
    tester,
  ) async {
    final ride = Ride()..stubCommands();
    ride.handleEvent(
      jsonEncode({
        'type': 'bundles',
        'data': [
          {
            'name': 'demo',
            'version': '0.1.0',
            'enabled': true,
            'declared': const <String>[],
            'approved': const <String>[],
            'pending': const <String>[],
            'modules': const ['demo'],
            'essential': false,
            'order': 1,
            'source': {
              'kind': 'remote',
              'spec': 'owner/demo',
              'url': 'https://example.com/demo.zip',
              'tag': 'v0.1.0',
              'sha256': 'abc',
            },
            'installed_at': '2026-12-06T00:00:00Z',
            'last_error': null,
          },
        ],
      }),
    );
    final commands = <Map<String, dynamic>>[];
    ride.commandStub = (command) async {
      if (command['type'] == 'bundle_version') {
        return {
          'client': {
            'version': '0.1.0',
            'protocol': '0.1.0',
            'git_sha': 'abc12345',
            'build_time': '2026-12-06T00:00:00Z',
          },
        };
      }
      commands.add(command);
      return {
        'report': {
          'name': 'demo',
          'version': '0.2.0',
          'installed': true,
          'enabled': true,
          'pending': const <String>[],
          'warnings': const <String>[],
        },
      };
    };

    await tester.pumpWidget(
      _wrap(SingleChildScrollView(child: BundlesSection(ride: ride))),
    );
    await tester.pumpAndSettle();

    expect(
      find.text('Ride 0.1.0 (abc12345 · 2026-12-06T00:00:00Z)'),
      findsOneWidget,
    );

    await tester.tap(find.text('demo'));
    await tester.pumpAndSettle();
    expect(find.text('Source: owner/demo (v0.1.0)'), findsOneWidget);

    await tester.tap(find.byIcon(FluentIcons.update_restore));
    await tester.pumpAndSettle();
    expect(commands.single['type'], 'bundle_upgrade');
    expect(commands.single['name'], 'demo');
    expect(find.text('Upgraded demo'), findsOneWidget);
  });
}
