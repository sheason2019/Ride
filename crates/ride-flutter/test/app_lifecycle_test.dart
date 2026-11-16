import 'package:flutter/widgets.dart' show AppLifecycleState;
import 'package:flutter_test/flutter_test.dart';
import 'package:ride_gui/app/resume.dart';

/// A redial is what a phone needs when it comes back from the background: the
/// socket it left open never reported the failure, so nothing inside the
/// client can notice it stopped being read.
void main() {
  /// A `Resume` counting the redials it asks for.
  ({Resume resume, List<String> redials}) counting() {
    final redials = <String>[];
    return (resume: Resume(redial: () => redials.add('redial')), redials: redials);
  }

  test('coming back from the background redials once', () {
    final (:resume, :redials) = counting();
    resume.take(AppLifecycleState.paused);
    resume.take(AppLifecycleState.resumed);
    expect(redials, hasLength(1));
  });

  /// A desktop window is never `paused`: it reports `inactive` when another
  /// window takes focus and `hidden` when it is minimized, and it goes on
  /// reading its socket either way. A redial there would re-sync the
  /// conversation each time the user clicked away.
  test('a desktop window losing focus redials nothing', () {
    final (:resume, :redials) = counting();
    for (final state in [
      AppLifecycleState.inactive,
      AppLifecycleState.hidden,
      AppLifecycleState.resumed,
      AppLifecycleState.inactive,
    ]) {
      resume.take(state);
    }
    expect(redials, isEmpty);
  });

  /// The event that says nothing changed is not a reason to redial: an app
  /// that comes to the front without having been away keeps its link.
  test('a first resume with nothing behind it redials nothing', () {
    final (:resume, :redials) = counting();
    resume.take(AppLifecycleState.resumed);
    expect(redials, isEmpty);
  });

  /// Two suspends in a row are still one coming back, not two.
  test('each backgrounding is answered by one redial', () {
    final (:resume, :redials) = counting();
    resume.take(AppLifecycleState.paused);
    resume.take(AppLifecycleState.paused);
    resume.take(AppLifecycleState.resumed);
    expect(redials, hasLength(1));

    resume.take(AppLifecycleState.paused);
    resume.take(AppLifecycleState.resumed);
    expect(redials, hasLength(2));
  });

  /// A detached app is going away for good; there is nothing left to redial.
  test('detaching redials nothing', () {
    final (:resume, :redials) = counting();
    resume.take(AppLifecycleState.paused);
    resume.take(AppLifecycleState.detached);
    expect(redials, isEmpty);
  });
}
