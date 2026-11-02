# Media Assets Foundation — Design

**Date:** 2026-10-21

**Goal:** Give Stories and their cast optional media (scene images, avatars,
character designs) without binding the data model, storage, or clients to any
one image provider — and before wiring a provider at all.

## The handle

Every media reference is `asset:<id>`. Character cards, script references and
narration text store only that handle; image bytes never enter the text
model's prompt. Providers, storage backends, and clients can change without
rewriting story content.

## Storage

- Bytes live in the workspace at `assets/<sha256>` (sharded by the first two
  hex characters); the `media_assets` row holds `id`, `sha256`, `media_type`,
  `kind`, `story_id` (provenance), `source`, `provider`, `model`, `prompt`,
  `references`, `created_at`.
- `AssetStore::put` validates type and size, hashes, writes once by content
  (temporary file then rename), and reuses the row for identical bytes.
- Assets are immutable and workspace-wide: forks share them; a story rewind
  drops references but never deletes bytes. Garbage collection is deferred.

## Delivery

- `GET /api/assets/{id}?expires=…&signature=…` streams bytes. The signature is
  HMAC-SHA256 over `id:expires`, derived from the workspace JWT key; the URL is
  valid for ten minutes.
- `POST /api/assets/{id}/url` (bearer-authenticated) signs one path. The
  bridge prefixes the daemon base URL and hands it to Flutter, so desktop and
  mobile load the same immutable, HTTP-cacheable URL through `Image.network`.
- The signed read route sits outside the bearer middleware: the signature is
  the capability.

## Character and script media

- `characters.avatar` is the portrait; `characters.attachments` are designs and
  references. Both accept data URLs (legacy) and asset handles.
- The Narrator's `cast` tool gains `avatar` (an index into the latest user
  images) and keeps `attachments`; picked images are stored as assets and the
  card keeps handles. The cast journal carries the handles through rewind and
  fork.
- The Host's `profile` stores picked script reference images as assets too;
  `stories.attachments` holds their handles. `reference` and `characters`
  resolve handles to image blocks for the model by reading the asset store.
- Profile cast/detail and script tabs resolve handles through the signed URL;
  data URLs keep working. The Markdown renderer now renders images (including
  `asset:` sources) inline, which is the slot scene illustrations will use.

## Deferred

- Image provider adapters and an `illustrate` tool (the provider is not chosen
  yet). The store takes plain bytes, so any provider, CLI or upload can feed
  it later.
- Thumbnail generation, asset GC, and uploads from the Profile UI.
