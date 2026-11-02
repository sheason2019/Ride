# Story Data Through Tools — Design

**Date:** 2026-10-21

**Problem:** The fixed prompts embedded the live script, cast, and reference
count. Every Host edit or cast change rewrote the system prompt, so the cache
prefix was lost, and injecting the story text into the prompt also changed the
agents' behaviour distribution.

**Decision:** The fixed prompts stay generic. Story data is read through
tools; only behaviour rules live in the system prompt. This keeps the system
prompt and tool schemas stable across runs, so the request prefix is cached
until a compaction.

## Prompts

- `STORY_SYSTEM` and `HOST_SYSTEM` no longer include `story_context` (script,
  cast, reference count). No story data is injected.
- The Narrator is told to read `script`, `characters`, `logs`, and `reference`
  before the opening, after a compaction, and whenever the Host may have
  changed the script.
- The Host is told to read `profile`, `characters`, and `logs` before it
  begins and after a compaction.
- Every brevity hint is removed: no "short", "concise", "terse", or "keep the
  context small" in the fixed prompts or the tool descriptions. `STORY_SYSTEM`
  gains `## Expression` (complete, unambiguous prose; no telegraphic
  shorthand), the Host is told to be complete rather than terse, and the log
  instruction asks for entries a later turn can act on without guessing.

## Tools

- Narrator gains `script`: name, description, readiness, and reference count.
  Existing `characters`, `logs`, `reference`, and `cast` remain.
- Host keeps `profile` (get/update the script), `characters`, and `logs`.

## Host → Storyline updates

- A Host `profile` change to the description still writes the `Script updated`
  story log. After a ready Story with a Narrator head, the Host additionally
  appends a `ScriptUpdated` control to the Narrator's history: a pointer that
  says to read the latest script with `script`, never the script itself.
- `ride-agent` gains `Agent::note`: it appends a body at the head without
  starting a run; while a run is in flight it queues the note and appends it
  once the run settles. This keeps the cue out of the system prompt and out of
  the user's inbox, and keeps the prefix append-only.
- Clients render the control as a muted line ("The Host updated the script").

## Cache and compaction

- The system prompt and tool schemas never change while a context lives, so
  all dynamic content grows at the tail (tool results, control cues, prompts).
- A compaction rewrites the history anyway; after it, the fixed prompt tells
  the Narrator to re-read `script` and `characters`. No epoch snapshot or
  frozen prompt is needed.

## Out of scope

- Pushing the changed script text itself; the cue points at `script`.
- Host prompt compaction caching beyond the same static-prompt treatment.
