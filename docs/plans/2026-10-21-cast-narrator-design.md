# Cast as Narrator Branch State — Design

**Date:** 2026-10-21

**Problem:** The cast is Story-level and only the Host edits it. A Storyline
rewind rolls back the two logs but not the cast, so branches cut from the same
Story share one cast. User requirements and runtime character state also live
in the same table.

**Decision:** The Host owns the script and outline, including the characters
and images the user requires. The Narrator owns the cast, the story log, and
the character logs; all three are branch state.

## Data

- `character_events` is the cast journal:
  `id, story_id, character_id, action, name, persona, avatar, attachments,
  position, source, created_at`. `action` is `create`, `update` or `delete`;
  the row carries the full card state after the action.
- `characters` stays the materialized current cast: prompt injection, log name
  resolution, and the Profile's read-only cast list keep reading it. Every
  write goes through the journal, in one transaction with the card write.
- `character_logs` gains `character_name`, written at append time, and loses
  its `ON DELETE CASCADE` to `characters`: retiring a card must not erase its
  history.
- `stories.attachments` holds the script's reference images. The Host adds
  them through `profile`'s image indices; they never roll back with a
  Storyline because they belong to the script.

## Rewind and fork

- A rewind uses the existing choice-log boundary: non-Host cast events at or
  after the boundary are deleted, then the materialized cast is rebuilt by
  replaying the remaining events in order. A card created on the discarded
  branch disappears; an update reverts to the earlier event; a delete returns.
- "Before the story began" deletes every non-Host cast event. A migrated
  Story keeps the Host-seeded baseline; a new Story starts with an empty cast
  and the Narrator builds it in the opening.
- A fork copies events up to its cutoff with remapped character ids, replays
  them into the new Story's cast, and copies character logs up to the cutoff
  with their stored names. A fork's cast is now the cast as of the fork point,
  not as of the moment the fork is made.

## Tools and prompts

- Narrator: gains `cast` (create/update/delete) and `reference` (view a script
  reference image); keeps `characters` (read), `logs`, `log`.
- Host: loses `cast`; keeps `characters` (read), `profile`, `ready_story`,
  `logs`.
- `profile` (Host) gains `attachments`: zero-based indices into the images of
  the user's most recent Host message, appended to the script references.
- The Narrator creates cards for the script's required cast at the opening and
  keeps the cast current as the story changes. The Host writes user-required
  characters and images into the script and outline, and may read the cast but
  not edit it.

## UI

- Profile → Cast stays a read-only list; its hint says the Narrator maintains
  it.
- Profile → Script shows the script's reference images under the description.
- Character detail keeps its read-only card and reference images; its note
  says the Narrator maintains the card during play.

## Migration

- Create `character_events` and seed one `create` event per existing card
  (`source = host`, `created_at = card.created_at`) so old Stories keep their
  cast as a script baseline.
- Rebuild `character_logs` with `character_name` backfilled from the cast and
  without the cascade foreign key.
- Add `stories.attachments` defaulting to `[]`.

## Out of scope

- Rewinding the Host thread.
- User editing of cast cards.
- Removing script reference images.
- Deleting character logs when a card is retired.
