import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:ride_gui/l10n/l10n.dart';
import 'package:ride_gui/ui/context_menu.dart';

void main() {
  testWidgets('a menu opens at the pointer below the window bar', (
    tester,
  ) async {
    await tester.pumpWidget(
      FluentApp(
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        builder: (context, child) => Column(
          children: [
            const SizedBox(height: 120, child: Text('window bar')),
            Expanded(child: child ?? const SizedBox()),
          ],
        ),
        home: ScaffoldPage(
          content: Center(
            child: ContextMenuArea(
              menuBuilder: (context, close) => MenuFlyout(
                items: [
                  MenuFlyoutItem(text: const Text('Delete'), onPressed: close),
                ],
              ),
              child: const SizedBox(
                width: 160,
                height: 40,
                child: Center(child: Text('Target')),
              ),
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    final target = find.text('Target');
    final pointer = tester.getCenter(target);
    await tester.longPress(target);
    await tester.pumpAndSettle();

    expect(find.text('Delete'), findsOneWidget);
    final menuTop = tester.getTopLeft(find.byType(MenuFlyout)).dy;
    expect(
      (menuTop - pointer.dy).abs(),
      lessThan(20),
      reason:
          'the menu must use the pointer position in the navigator, not '
          'the window position',
    );

    await tester.tap(find.text('Delete'));
    await tester.pumpAndSettle();
  });
}
