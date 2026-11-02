# Cast as Narrator Branch State — Implementation Plan

> **For the implementing agent:** follow the design in
> `docs/plans/2026-10-21-cast-narrator-design.md`. Verify with `cargo check`
> only; do not run `cargo build` or `cargo test` unless the user asks, and do
> not commit unprompted.

**Goal:** Move the cast from the Host/script layer to the Narrator's branch
state, journaled like the two logs, with script reference images left to the
Host.

**Tech stack:** SeaORM migrations, ride-runtime, ride-daemon, Flutter.

---

### Task 1: Schema

**Files:**
- Create: `crates/ride-migration/src/m20261021_000013_cast_events.rs`
- Modify: `crates/ride-migration/src/lib.rs`

Steps:
1. Create `character_events` with `id`, `story_id` (FK, cascade), `character_id`,
   `action`, `name`, `persona`, `avatar`, `attachments` JSON, `position`,
   `source`, `created_at`; index `(story_id, created_at)`.
2. Seed one `create` row per existing card (`source = host`,
   `created_at = card.created_at`).
3. Rebuild `character_logs` with `character_name` backfilled from
   `characters.name`, without the cascade FK; recreate its indexes.
4. Add `stories.attachments` JSON default `[]`.
5. Register the migration after `000012`.

### Task 2: Entities

**Files:**
- Create: `crates/ride-runtime/src/store/entity/character_events.rs`
- Modify: `crates/ride-runtime/src/store/entity/mod.rs`
- Modify: `crates/ride-runtime/src/store/entity/character_logs.rs`
- Modify: `crates/ride-runtime/src/store/entity/stories.rs`

Steps:
1. Add the `character_events` model with `Attachments` reused from
   `characters`.
2. Add `character_name: Option<String>` to `character_logs`.
3. Add `attachments: Attachments` to `stories`.

### Task 3: Cast journal writes

**Files:**
- Modify: `crates/ride-runtime/src/ride/characters.rs`

Steps:
1. Add `cast_create`, `cast_update`, `cast_delete` taking a `LogSource`; each
   writes the card and a full-state event in one transaction, then signals
   `story_changes`.
2. Keep `create_character`/`update_character`/`delete_character` as
   `LogSource::User` wrappers.
3. Add `rebuild_cast(story_id)`: delete the story's cards and replay its
   events (`create` sets the card and its created_at; `update` patches fields;
   `delete` removes) in a transaction.

### Task 4: Rewind

**Files:**
- Modify: `crates/ride-runtime/src/agent_runtime/decisions.rs`

Steps:
1. In `delete_logs_since`, also delete non-Host `character_events` at or after
   the boundary, then rebuild the cast.
2. For `rewind_to_start`, delete every non-Host cast event and rebuild.
3. Signal `story_changes` after the rebuild.

### Task 5: Fork

**Files:**
- Modify: `crates/ride-runtime/src/ride/stories.rs`

Steps:
1. `fork_story` reads the source's events up to the cutoff and remaps every
   character id.
2. `insert_story` inserts the remapped events, replays them into the new cast,
   and copies character logs up to the cutoff with `character_name` and the
   remapped ids. Remove the old direct card copy.
3. Keep `create_story` with no events.

### Task 6: Character log names

**Files:**
- Modify: `crates/ride-runtime/src/ride/logs.rs`

Steps:
1. `append_character_logs` stores the card name in `character_name`.
2. `character_entry` reads the stored name; `LogScope::Character` and
   `LogScope::All` stop resolving names from the live cast (fall back only for
   legacy empty names).

### Task 7: Script reference images

**Files:**
- Modify: `crates/ride-runtime/src/ride/stories.rs`
- Modify: `crates/ride-runtime/src/tools/built_in/profile.rs`
- Modify: `crates/ride-runtime/src/agent_runtime/settings.rs`
- Create: `crates/ride-runtime/src/tools/built_in/reference.rs`
- Modify: `crates/ride-runtime/src/tools/built_in/mod.rs`
- Modify: `crates/ride-runtime/src/tools/built_in/characters.rs`

Steps:
1. Add `add_story_references(id, urls)` appending unique URLs and signalling
   the Story change.
2. `StoryProfileInput.attachments` picks images from the latest Host user
   message via the shared image helper; the outcome reports the reference
   count.
3. `story_context` mentions the reference count.
4. `reference` tool views one script reference image; expose the image source
   parser from `characters.rs` for reuse.
5. Give `story_tools` the `reference` tool and `cast`; remove `cast` from
   `host_tools`.

### Task 8: Prompts

**Files:**
- Modify: `crates/ride-runtime/src/agent_runtime/settings.rs`

Steps:
1. STORY_SYSTEM: the Narrator owns the cast; create cards for the script's
   required cast at the opening and keep them current; the script's characters
   and images are given direction.
2. HOST_SYSTEM: the Host owns the script and outline, including user-required
   characters and images; it may read but not edit the cast.
3. HOST_LOGS and the tool descriptions no longer mention the Host editing the
   cast.

### Task 9: Flutter

**Files:**
- Create: `crates/ride-flutter/lib/ui/reference_images.dart`
- Modify: `crates/ride-flutter/lib/forms/character_detail_page.dart`
- Modify: `crates/ride-flutter/lib/forms/story_profile_page.dart`
- Modify: `crates/ride-flutter/lib/l10n/app_en.arb`, `app_zh.arb`, generated

Steps:
1. Extract the reference-image thumbnails and preview dialog into a shared
   widget.
2. Show `story['attachments']` under the script tab.
3. Update the cast/script/character hints to the new ownership.
4. Regenerate l10n and run `flutter analyze --no-pub`.

### Task 10: Verification

1. `cargo fmt --all`.
2. `cargo check -p ride-agent -p ride-runtime -p ride-daemon -p ride-ratatui -p ride-flutter --all-targets`.
3. `flutter analyze --no-pub`.
4. Report the remaining pre-existing infos only.
