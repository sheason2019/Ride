# Ride Devil Mascot 3D & Reference Assets

This directory holds the authoring assets and multi-view design references for the **Ride Devil Mascot** VRM 1.0 character (`crates/ride-std/ui/entries/avatar/public/models/ride-mascot.vrm`). They are kept outside `crates/ride-std/ui/dist/avatar/` so runtime OCI bundles remain lean while giving collaborating agents full visual context and an editable Blender master file.

Brand logo origin: [`crates/ride-tauri/icons/icon.png`](../../../../crates/ride-tauri/icons/icon.png).

## Reference Turnaround Sheets (`references/`)

| File | Description | Primary Use |
| --- | --- | --- |
| `references/00-2d-turnaround.png` | 2D anime Front / Left / Back turnaround sheet | Overall proportions, silhouette & outfit layout |
| `references/01-2d-front.png` | 2D anime full-body front design | Color palette, facial expression, heart mark & accessories |
| `references/02-3d-top-back.png` | 3D top-back view | Crown hair parting, 4-ring horns & cross-back straps |
| `references/03-3d-front-left-3q.png` | 3D front-left 3/4 view | Side bangs, cheek volume, dress pleats & earrings |
| `references/04-3d-front.png` | 3D front orthographic view | Primary alignment benchmark (`front`) |
| `references/05-3d-left.png` | 3D left profile orthographic view | Alignment benchmark (`left`) & elf ear / hair sweep |
| `references/06-3d-right.png` | 3D right profile orthographic view | Alignment benchmark (`right`) |
| `references/07-3d-back.png` | 3D back orthographic view | Alignment benchmark (`back`) & hair back silhouette |
| `references/08-3d-bottom-up.png` | 3D bottom-up view | Skirt inner lace hem & heart-bow boots |
| `references/09-3d-front-right-3q.png` | 3D front-right 3/4 view | Asymmetric belt charm & 3/4 lighting reference |

## Master Blender Scene (`ride-mascot.blend`)

Packed Blender 5.x scene (`11.87 MB`, all textures embedded) with clean VRM 1.0 `MToon` shading matching `ACESFilmic` + 3-point stage lighting:

- **Rig (`Armature`)**: 50+ VRM 1.0 humanoid & 3-segment finger bones, `left_eye` / `right_eye` gaze bones (`vrm1.look_at`), and 10 SpringBone chains (ahoge, hair L/R/B, bat earrings L/R, skirt F/B/L/R).
- **Semantic Meshes (6 objects)**:
  - `Body`: dress, puff sleeves, lace hem, studded choker, boots, hands (~58k tris)
  - `Hair`: layered winged pink bob, M-bangs, ahoge (~46k tris)
  - `Face`: porcelain front-face UV-zoom patch (`MascotFaceFrontMat`, crisp vector left-cheek heart), curved 3D blink/wink shells reusing `MascotFaceFrontMat` sampled at pure cheek skin UV, recessed 3D oral pocket with fangs & tongue (~20k tris)
  - `Horns`: undecimated 4-ring devil horns (~9,898 tris)
  - `Eyes`: carved 3D sockets + `1024x1024` anime ruby-to-pink eyeballs skinned to `left_eye`/`right_eye`
  - `Earrings`: hard-surface silver hoops, links, black bat-wing charms & red upper studs
- **Materials**: 13 `VRMC_materials_mtoon` materials (zero noisy normal/metallicRoughness maps or clearcoat glare).
- **Existing `Face` Shape Keys**: `blink`, `blink_left`, `blink_right`, `relaxed`, `happy`, `aa`, `oh`, `ou`, `ee`, `ih`, `surprised`.

### Next Steps for Fine-Grained Facial Expressions

When refining facial expressions directly on `Face` inside `ride-mascot.blend`:

- Add orthogonal Shape Keys for eyebrows (`brow_up`, `brow_furrow`, `brow_sad`), lower-lid cheek smile (`eye_smile`), asymmetric mouth corners (`smile`, `frown`, `smirk`), and blush/catchlight overlays (`blush`, `sparkle`).
- Keep `blink_left` / `blink_right` sampling `MascotFaceFrontMat` at the pure cheek patch so closed lids match surrounding skin tone under any angle.
- Export back to [`crates/ride-std/ui/entries/avatar/public/models/ride-mascot.vrm`](../../../../crates/ride-std/ui/entries/avatar/public/models/ride-mascot.vrm).

## Common Commands

Build the avatar frontend bundle (copies `public/models/ride-mascot.vrm` into `dist/avatar/models/`):

```bash
node crates/ride-std/ui/build.mjs --only avatar
```

Run the 4-view quantitative photo-alignment benchmark (defaults to `references/04..07-*.png`):

```bash
/Applications/Blender.app/Contents/MacOS/Blender --background --python-exit-code 1 \
  --python scripts/align_eval_mascot.py -- \
  --vrm crates/ride-std/ui/entries/avatar/public/models/ride-mascot.vrm \
  --out-dir /tmp/align_eval
```

Re-export from a raw source `.glb` via the CLI-parameterized pipeline:

```bash
/Applications/Blender.app/Contents/MacOS/Blender --background --python-exit-code 1 \
  --python scripts/glb_to_vrm.py -- \
  --input <source.glb> \
  --output crates/ride-std/ui/entries/avatar/public/models/ride-mascot.vrm \
  --save-blend crates/ride-std-ext/ride-std-ext-avatar/assets/ride-mascot.blend
```
