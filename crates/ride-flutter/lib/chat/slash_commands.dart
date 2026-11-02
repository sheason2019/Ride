import 'package:fluent_ui/fluent_ui.dart';

/// The session's slash commands as two aligned columns: the usage keeps its
/// full width on one line, and the description takes what is left.
class SlashCommandList extends StatelessWidget {
  const SlashCommandList({super.key, required this.commands});

  final List<Map<String, dynamic>> commands;

  static const _usage = TextStyle(fontSize: 12, fontFamily: 'Consolas');
  static const _description = TextStyle(fontSize: 12);

  @override
  Widget build(BuildContext context) {
    return Table(
      columnWidths: const {0: IntrinsicColumnWidth(), 1: FlexColumnWidth()},
      defaultVerticalAlignment: TableCellVerticalAlignment.top,
      children: [
        for (final item in commands)
          TableRow(
            children: [
              Padding(
                padding: const EdgeInsets.only(right: 16, top: 3, bottom: 3),
                child: Text(
                  '${item['usage']}',
                  maxLines: 1,
                  softWrap: false,
                  style: _usage,
                ),
              ),
              Padding(
                padding: const EdgeInsets.symmetric(vertical: 3),
                child: Text('${item['description']}', style: _description),
              ),
            ],
          ),
      ],
    );
  }
}
