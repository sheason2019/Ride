import 'package:fluent_ui/fluent_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:ride_gui/chat/tool_row.dart';
import 'package:ride_gui/l10n/l10n.dart';

import 'support/view.dart';

Future<void> _pump(
  WidgetTester tester,
  Map<String, dynamic> part, {
  bool open = false,
}) async {
  await tester.pumpWidget(
    FluentApp(
      localizationsDelegates: AppLocalizations.localizationsDelegates,
      supportedLocales: AppLocalizations.supportedLocales,
      home: ScaffoldPage(
        content: ListView(
          children: [ToolRow(part: partOf(part), open: open, onToggle: () {})],
        ),
      ),
    ),
  );
  await tester.pumpAndSettle();
}

void main() {
  testWidgets('a script change names the script, not JSON', (tester) async {
    await _pump(tester, {
      'kind': 'tool',
      'name': 'story',
      'verb': 'script-update',
      'category': 'plain',
      'target': 'Ashfall',
      'arguments': '{\n  "action": "write"\n}',
    });

    expect(find.text('Script updated'), findsOneWidget);
    expect(find.text('Ashfall'), findsOneWidget);
    expect(find.text('story'), findsNothing);
  });

  testWidgets('a cast update names the character and its images', (
    tester,
  ) async {
    await _pump(tester, {
      'kind': 'tool',
      'name': 'cast',
      'verb': 'cast-add',
      'category': 'story',
      'target': 'Ash',
      'reference_images': 2,
    });

    expect(find.text('Character added'), findsOneWidget);
    expect(find.text('Ash'), findsOneWidget);
    expect(find.text('2 reference images'), findsOneWidget);
    expect(find.byType(Card), findsNothing);
  });

  testWidgets('a log entry shows its kind and title on one line', (
    tester,
  ) async {
    await _pump(tester, {
      'kind': 'tool',
      'name': 'log',
      'verb': 'log-add',
      'category': 'story',
      'tag': 'beat',
      'target': 'The crystal vein',
    });

    expect(find.text('Development logged'), findsOneWidget);
    expect(find.text('Beat · The crystal vein'), findsOneWidget);
  });

  testWidgets('other tools keep a friendly line with their summary', (
    tester,
  ) async {
    await _pump(tester, {
      'kind': 'tool',
      'name': 'bash',
      'verb': 'run',
      'category': 'plain',
      'target': 'git status --short',
      'arguments': 'git status --short',
    });

    expect(find.text('Ran a command'), findsOneWidget);
    expect(find.text('git status --short'), findsOneWidget);
    expect(find.text('bash'), findsNothing);
  });

  testWidgets('a persona update shows what was written', (tester) async {
    const text =
        'I am Fifi, a small demon spirit with pink hair and a mischievous grin.';
    await _pump(tester, {
      'kind': 'tool',
      'name': 'persona',
      'verb': 'persona-update',
      'category': 'prose',
      'target': text,
    });

    expect(find.text('Persona updated'), findsOneWidget);
    expect(find.text(text), findsOneWidget);
    expect(find.text('persona'), findsNothing);
    expect(find.byTooltip(text), findsOneWidget);
  });

  testWidgets('a persona read is not reported as an update', (tester) async {
    await _pump(tester, {
      'kind': 'tool',
      'name': 'persona',
      'verb': 'persona-read',
      'category': 'prose',
    });

    expect(find.text('Read persona'), findsOneWidget);
    expect(find.text('Persona updated'), findsNothing);
    expect(find.text('persona'), findsNothing);
  });

  testWidgets('a persona avatar shows the saved handle', (tester) async {
    await _pump(tester, {
      'kind': 'tool',
      'name': 'persona',
      'verb': 'persona-update',
      'category': 'prose',
      'target': 'asset:avatars/fifi.png',
    });

    expect(find.text('Persona updated'), findsOneWidget);
    expect(find.text('asset:avatars/fifi.png'), findsOneWidget);
  });

  testWidgets('a cast update names the character it saved', (tester) async {
    await _pump(tester, {
      'kind': 'tool',
      'name': 'cast',
      'verb': 'cast-update',
      'category': 'story',
      'target': 'Ash',
    });

    expect(find.text('Character updated'), findsOneWidget);
    expect(find.text('Ash'), findsOneWidget);
  });

  testWidgets('publishing a story reads as its own action', (tester) async {
    await _pump(tester, {
      'kind': 'tool',
      'name': 'story',
      'verb': 'script-publish',
      'category': 'plain',
      'target': 'Ashfall',
    });

    expect(find.text('Story published'), findsOneWidget);
    expect(find.text('Ashfall'), findsOneWidget);
  });

  testWidgets('a returned call shows how long it took', (tester) async {
    await _pump(tester, {
      'kind': 'tool',
      'name': 'bash',
      'verb': 'run',
      'category': 'plain',
      'target': 'git status --short',
      'arguments': 'git status --short',
      'elapsed_ms': 5400,
      'running': false,
    });

    expect(find.text('5.4s'), findsOneWidget);
  });

  testWidgets('a running call shows the time so far', (tester) async {
    await tester.pumpWidget(
      FluentApp(
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: ScaffoldPage(
          content: ListView(
            children: [
              ToolRow(
                part: partOf({
                  'kind': 'tool',
                  'name': 'bash',
                  'verb': 'run',
                  'category': 'plain',
                  'target': 'make',
                  'arguments': 'make',
                  'elapsed_ms': 1500,
                  'running': true,
                  'since': DateTime.now().subtract(
                    const Duration(milliseconds: 1500),
                  ),
                }),
                open: false,
                onToggle: () {},
              ),
            ],
          ),
        ),
      ),
    );
    await tester.pump();

    expect(
      find.byWidgetPredicate(
        (widget) =>
            widget is Text && RegExp(r'^\d+\.\ds$').hasMatch(widget.data ?? ''),
      ),
      findsOneWidget,
    );
    // Disposes the row with its ticker before the test ends.
    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('an image view names the source it showed', (tester) async {
    await _pump(tester, {
      'kind': 'tool',
      'name': 'reference',
      'verb': 'reference',
      'category': 'plain',
      'target': r'C:\tmp\test.png',
    });

    expect(find.text('Viewed an image'), findsOneWidget);
    expect(find.text(r'C:\tmp\test.png'), findsOneWidget);
  });

  testWidgets('a memory update names what it recorded', (tester) async {
    await _pump(tester, {
      'kind': 'tool',
      'name': 'memory',
      'verb': 'memory-update',
      'category': 'prose',
      'target': 'Rewrote the scroll',
    });

    expect(find.text('Memory updated'), findsOneWidget);
    expect(find.text('Rewrote the scroll'), findsOneWidget);
    expect(find.text('memory'), findsNothing);
  });

  testWidgets('a memory read says it read, not updated', (tester) async {
    await _pump(tester, {
      'kind': 'tool',
      'name': 'memory',
      'verb': 'memory-read',
      'category': 'prose',
    });

    expect(find.text('Read memory'), findsOneWidget);
    expect(find.text('memory'), findsNothing);
  });

  testWidgets('a memory search shows its query', (tester) async {
    await _pump(tester, {
      'kind': 'tool',
      'name': 'memory',
      'verb': 'memory-read',
      'category': 'prose',
      'target': 'scroll',
    });

    expect(find.text('Read memory'), findsOneWidget);
    expect(find.text('scroll'), findsOneWidget);
  });

  testWidgets('a memory record shows the cited record', (tester) async {
    await _pump(tester, {
      'kind': 'tool',
      'name': 'memory',
      'verb': 'memory-read',
      'category': 'prose',
      'target': '0198f0c4-1a2b-7c3d-8e4f-0123456789ab',
    });

    expect(find.text('Read memory'), findsOneWidget);
    expect(find.text('0198f0c4-1a2b-7c3d-8e4f-0123456789ab'), findsOneWidget);
  });

  testWidgets('an old call without a result does not keep running', (
    tester,
  ) async {
    await _pump(tester, {
      'kind': 'tool',
      'name': 'cast',
      'verb': 'cast-update',
      'category': 'story',
      'target': 'Ash',
      'unfinished': true,
    });

    expect(find.text('Character updated'), findsOneWidget);
    expect(find.text('unfinished'), findsOneWidget);
    expect(find.byType(ProgressRing), findsNothing);
  });

  testWidgets('a call stays one line until it is opened', (tester) async {
    await _pump(tester, {
      'kind': 'tool',
      'name': 'bash',
      'verb': 'run',
      'category': 'plain',
      'target': 'git status --short',
      'arguments': 'git status --short',
      'output': ' M lib/chat/tool_row.dart',
    });

    expect(find.text('git status --short'), findsOneWidget);
    expect(find.text('Arguments'), findsNothing);
    expect(find.text('Output'), findsNothing);
    expect(find.text(' M lib/chat/tool_row.dart'), findsNothing);
  });

  testWidgets('an opened command shows how it was run and its streams', (
    tester,
  ) async {
    const command = "printf '%s\\n' done";
    await _pump(tester, {
      'kind': 'tool',
      'name': 'bash',
      'verb': 'run',
      'category': 'plain',
      'target': command,
      'arguments': command,
      'output': 'done',
      'stderr': 'warn',
      'exit_code': 0,
    }, open: true);

    expect(find.text('Arguments'), findsOneWidget);
    expect(find.text('Output'), findsOneWidget);
    expect(find.text('Error output'), findsOneWidget);
    expect(find.text(command), findsNWidgets(2));
    expect(find.text('done'), findsOneWidget);
    expect(find.text('warn'), findsOneWidget);
    expect(find.text('Exit code 0'), findsOneWidget);
  });

  testWidgets('an opened MCP call shows the arguments it was given', (
    tester,
  ) async {
    await _pump(tester, {
      'kind': 'tool',
      'name': 'mcp_video',
      'verb': 'mcp',
      'category': 'mcp',
      'target': 'video',
      'arguments': '{\n  "video_url": "https://example.com/a.mp4",\n  "frames": 8\n}',
      'output': 'the frames say it is dusk',
    }, open: true);

    expect(find.text('Arguments'), findsOneWidget);
    expect(
      find.textContaining('"video_url": "https://example.com/a.mp4"'),
      findsOneWidget,
    );
    expect(find.text('the frames say it is dusk'), findsOneWidget);
  });

  testWidgets('an opened call with no arguments shows only its answer', (
    tester,
  ) async {
    await _pump(tester, {
      'kind': 'tool',
      'name': 'casts',
      'verb': 'cast-list',
      'category': 'plain',
      'output': 'Ash · Fifi',
    }, open: true);

    expect(find.text('Arguments'), findsNothing);
    expect(find.text('Output'), findsOneWidget);
    expect(find.text('Ash · Fifi'), findsOneWidget);
  });
}
