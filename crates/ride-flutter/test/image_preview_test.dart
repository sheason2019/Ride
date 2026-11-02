import 'dart:convert';

import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:photo_view/photo_view.dart';
import 'package:ride_gui/app/window.dart';
import 'package:ride_gui/l10n/l10n.dart';
import 'package:ride_gui/ui/image_preview.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  // A 1x1 transparent PNG.
  final png = base64Decode(
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAAC0lEQVR4nGNgAAIA'
    'AAUAAXpeqz8AAAAASUVORK5CYII=',
  );

  testWidgets('an image opens in the gesture preview and closes', (
    tester,
  ) async {
    await tester.pumpWidget(
      FluentApp(
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: ScaffoldPage(
          content: Builder(
            builder: (context) => Center(
              child: Button(
                onPressed: () => showImagePreview(context, bytes: png),
                child: const Text('open'),
              ),
            ),
          ),
        ),
      ),
    );

    await tester.tap(find.text('open'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 200));

    expect(find.byType(PhotoView), findsOneWidget);
    expect(find.byIcon(FluentIcons.chrome_close), findsOneWidget);

    await tester.tap(find.byIcon(FluentIcons.chrome_close));
    await tester.pumpAndSettle();

    expect(find.byType(PhotoView), findsNothing);
  });

  testWidgets('the window bar stays clickable behind the preview', (
    tester,
  ) async {
    var bar = 0;
    await tester.pumpWidget(
      FluentApp(
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        // The bar is window chrome above the Navigator, as in the app.
        builder: (context, child) => Column(
          children: [
            GestureDetector(
              behavior: HitTestBehavior.opaque,
              onTap: () => bar++,
              child: const SizedBox(
                height: rideTitleBarHeight,
                width: double.infinity,
                child: Text('bar'),
              ),
            ),
            Expanded(child: child ?? const SizedBox()),
          ],
        ),
        home: ScaffoldPage(
          content: Builder(
            builder: (context) => Center(
              child: Button(
                onPressed: () => showImagePreview(context, bytes: png),
                child: const Text('open'),
              ),
            ),
          ),
        ),
      ),
    );

    await tester.tap(find.text('open'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 200));
    expect(find.byType(PhotoView), findsOneWidget);

    await tester.tapAt(const Offset(400, rideTitleBarHeight / 2));
    await tester.pump();
    expect(bar, 1);
  });
}
