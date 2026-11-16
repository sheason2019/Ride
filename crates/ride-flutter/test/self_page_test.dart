import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:ride_gui/app_state.dart';
import 'package:ride_gui/forms/self_page.dart';
import 'package:ride_gui/l10n/l10n.dart';
import 'package:ride_gui/ui/reference_images.dart';

class _SelfRide extends Ride {
  _SelfRide(this.state);

  final Map<String, dynamic> state;

  @override
  Future<Map<String, dynamic>> agentSelf(String id) async => state;
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  testWidgets('the self page reads the profile and the persona', (
    tester,
  ) async {
    final ride = _SelfRide({
      'agent_id': 'a1',
      'name': 'Ada',
      'description': 'A concise guide to maps and long walks.',
      'avatar': 'asset:avatars/ada.png',
      'persona': {
        'text': 'I keep answers short and ask before assuming.',
        'updated_at': '2026-10-25T10:00:00Z',
      },
    });
    await tester.pumpWidget(
      FluentApp(
        locale: const Locale('en'),
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: ScaffoldPage(
          content: SelfPage(ride: ride, agentId: 'a1'),
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.text('Ada'), findsWidgets);
    expect(
      find.text('A concise guide to maps and long walks.'),
      findsOneWidget,
    );
    expect(find.byType(MediaAvatar), findsOneWidget);
    expect(
      find.text('I keep answers short and ask before assuming.'),
      findsOneWidget,
    );
  });

  testWidgets('an agent with no self shows its empty states', (tester) async {
    final ride = _SelfRide({'agent_id': 'a1', 'name': 'Ada'});
    await tester.pumpWidget(
      FluentApp(
        locale: const Locale('en'),
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: ScaffoldPage(
          content: SelfPage(ride: ride, agentId: 'a1'),
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.text('No public profile yet.'), findsOneWidget);
    expect(find.text('No persona written yet.'), findsOneWidget);
  });
}
