import 'package:fluent_ui/fluent_ui.dart';
import 'package:go_router/go_router.dart';

import '../app_state.dart';
import '../chat/chat_view.dart';
import '../chat/new_chat_page.dart';
import '../forms/character_detail_page.dart';
import '../forms/save_page.dart';
import '../forms/self_page.dart';
import '../forms/story_profile_page.dart';
import '../settings/settings_page.dart';
import '../ui/shell.dart';

/// The path of a Story archive.
String storyProfilePath(String storyId) => '/stories/$storyId/profile';

/// The path of one Narrator save of a Story.
String savePath(String storyId, String narratorId) =>
    '/stories/$storyId/profile/narrators/$narratorId';

/// The path of an ordinary agent's self page.
String selfPath(String agentId) => '/agents/$agentId/self';

/// The path of one character card of a Narrator save.
String characterDetailPath(
  String storyId,
  String narratorId,
  String characterId,
) => '/stories/$storyId/profile/narrators/$narratorId/characters/$characterId';

/// The app's pages. The open conversation is the root; the archive, a
/// character card and settings are nested above it, so the chat stays alive
/// underneath and back returns to it.
GoRouter rideRouter(Ride ride) {
  return GoRouter(
    initialLocation: '/',
    routes: [
      ShellRoute(
        builder: (context, state, child) => AnimatedBuilder(
          animation: ride,
          builder: (context, _) => Shell(ride: ride, child: child),
        ),
        routes: [
          GoRoute(
            path: '/',
            builder: (context, state) => _page(
              _Watch(
                ride: ride,
                builder: (context) => ride.selected == null
                    ? _newChat(ride)
                    : ChatView(key: ValueKey(ride.selected), ride: ride),
              ),
            ),
            routes: [
              GoRoute(
                path: 'stories/:storyId/profile',
                builder: (context, state) {
                  final storyId = state.pathParameters['storyId']!;
                  return _page(
                    _Watch(
                      ride: ride,
                      builder: (context) => StoryProfilePage(
                        key: ValueKey('story:$storyId'),
                        ride: ride,
                        storyId: storyId,
                      ),
                    ),
                  );
                },
                routes: [
                  GoRoute(
                    path: 'narrators/:narratorId',
                    builder: (context, state) {
                      final storyId = state.pathParameters['storyId']!;
                      final narratorId = state.pathParameters['narratorId']!;
                      return _page(
                        _Watch(
                          ride: ride,
                          builder: (context) => SavePage(
                            key: ValueKey('save:$narratorId'),
                            ride: ride,
                            storyId: storyId,
                            narratorId: narratorId,
                          ),
                        ),
                      );
                    },
                    routes: [
                      GoRoute(
                        path: 'characters/:characterId',
                        builder: (context, state) {
                          final narratorId =
                              state.pathParameters['narratorId']!;
                          final characterId =
                              state.pathParameters['characterId']!;
                          return _page(
                            _Watch(
                              ride: ride,
                              builder: (context) => CharacterDetailPage(
                                key: ValueKey(
                                  'character:$narratorId:$characterId',
                                ),
                                ride: ride,
                                narratorId: narratorId,
                                characterId: characterId,
                              ),
                            ),
                          );
                        },
                      ),
                    ],
                  ),
                ],
              ),
              GoRoute(
                path: 'agents/:agentId/self',
                builder: (context, state) {
                  final agentId = state.pathParameters['agentId']!;
                  return _page(
                    _Watch(
                      ride: ride,
                      builder: (context) => SelfPage(
                        key: ValueKey('self:$agentId'),
                        ride: ride,
                        agentId: agentId,
                      ),
                    ),
                  );
                },
              ),
              GoRoute(
                path: 'settings',
                builder: (context, state) => _page(
                  _Watch(
                    ride: ride,
                    builder: (context) => SettingsPage(
                      key: const ValueKey('settings'),
                      ride: ride,
                    ),
                  ),
                ),
              ),
            ],
          ),
        ],
      ),
    ],
  );
}

/// A page owns its own surface: Fluent's scaffold paints the page background,
/// so the page below is covered while the navigator swaps them.
Widget _page(Widget child) {
  return ScaffoldPage(padding: EdgeInsets.zero, content: child);
}

/// The empty page: a new agent. A Story is authored by an agent, so there is
/// no separate Story creation page.
Widget _newChat(Ride ride) {
  return NewChatPage(key: const ValueKey('new:agent'), ride: ride);
}

/// A page that rebuilds when the ride changes: each route keeps its own
/// element, so this listener replaces the one the shell used to provide.
class _Watch extends StatelessWidget {
  const _Watch({required this.ride, required this.builder});

  final Ride ride;
  final WidgetBuilder builder;

  @override
  Widget build(BuildContext context) {
    return AnimatedBuilder(
      animation: ride,
      builder: (context, _) => builder(context),
    );
  }
}
