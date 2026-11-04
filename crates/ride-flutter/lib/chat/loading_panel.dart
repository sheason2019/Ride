import 'package:fluent_ui/fluent_ui.dart';

/// The one thing a conversation shows while it is not ready to be read: a
/// ring, since the document arrives as one update and there is no part-way
/// to count.
class LoadingPanel extends StatelessWidget {
  const LoadingPanel({super.key});

  @override
  Widget build(BuildContext context) {
    return const Center(
      child: SizedBox(
        width: 20,
        height: 20,
        child: ProgressRing(strokeWidth: 2),
      ),
    );
  }
}
