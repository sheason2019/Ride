#!/usr/bin/env python3
"""
4-View Quantitative Photo Alignment Benchmark for Ride Devil Mascot VRM.

Renders the VRM (posed back to the reference A-Pose) from Front (4), Left Side (5),
Right Side (6), and Back (7) at 1536x1536 RGBA, registers each silhouette onto the
corresponding reference turnaround sheet (anchored from boots-bottom to choker/shoulder
so head/hair deviations are never hidden), computes Full-Body IoU, Head+Hair+Horns IoU,
and Head RGB MAE/PSNR, and saves side-by-side contour-overlay comparison sheets.
"""

from __future__ import annotations

import argparse
import json
import math
import sys
from pathlib import Path

import bpy
import numpy as np
from mathutils import Euler, Vector

REPO_ROOT = Path(__file__).resolve().parent.parent
DEFAULT_REF_DIR = REPO_ROOT / "crates/ride-std-ext/ride-std-ext-avatar/assets/references"
REF_FILENAMES = {
    "front": "04-3d-front.png",
    "left": "05-3d-left.png",
    "right": "06-3d-right.png",
    "back": "07-3d-back.png",
}


def parse_args() -> argparse.Namespace:
    argv = sys.argv
    argv = argv[argv.index("--") + 1 :] if "--" in argv else []
    parser = argparse.ArgumentParser(description="Evaluate 4-view photo alignment of mascot VRM")
    parser.add_argument("--vrm", required=True, help="Path to .vrm model")
    parser.add_argument("--out-dir", required=True, help="Output directory for overlay PNGs + metrics.json")
    parser.add_argument(
        "--ref-dir",
        default=str(DEFAULT_REF_DIR),
        help="Directory containing 04-3d-front.png .. 07-3d-back.png reference sheets",
    )
    parser.add_argument("--res", type=int, default=768, help="Render & evaluation square resolution")
    parser.add_argument("--arm-drop-deg", type=float, default=50.46, help="A-pose downward arm angle")
    return parser.parse_args(argv)


def clear_scene() -> None:
    for obj in list(bpy.data.objects):
        bpy.data.objects.remove(obj, do_unlink=True)
    for block in (bpy.data.meshes, bpy.data.armatures, bpy.data.materials, bpy.data.images, bpy.data.lights, bpy.data.cameras):
        for item in list(block):
            if item.users == 0:
                block.remove(item)


def ensure_vrm_addon() -> None:
    if hasattr(bpy.ops.import_scene, "vrm"):
        return
    for mod in ("bl_ext.user_default.vrm", "io_scene_vrm"):
        try:
            bpy.ops.preferences.addon_enable(module=mod)
            if hasattr(bpy.ops.import_scene, "vrm"):
                return
        except Exception:
            pass
    raise RuntimeError("VRM Add-on missing bpy.ops.import_scene.vrm")


def load_image_rgba(path: str, size: int) -> np.ndarray:
    img = bpy.data.images.load(path, check_existing=False)
    if img.size[0] != size or img.size[1] != size:
        img.scale(size, size)
    arr = np.array(img.pixels[:], dtype=np.float32).reshape((size, size, 4))
    bpy.data.images.remove(img)
    return arr  # bottom-up (row 0 = bottom)


def save_image_rgba(arr: np.ndarray, path: Path) -> None:
    h, w, _ = arr.shape
    img = bpy.data.images.new(name="_out", width=w, height=h, alpha=True)
    img.pixels[:] = np.clip(arr, 0.0, 1.0).astype(np.float32).ravel()
    img.filepath_raw = str(path)
    img.file_format = "PNG"
    img.save()
    bpy.data.images.remove(img)


def extract_ref_mask(ref_rgba: np.ndarray) -> tuple[np.ndarray, np.ndarray]:
    h, w, _ = ref_rgba.shape
    bg = np.median(ref_rgba[:, : max(8, w // 40), :3], axis=(0, 1))
    diff = np.linalg.norm(ref_rgba[:, :, :3] - bg[None, None, :], axis=2)
    # Exclude faint cool-grey floor drop shadows (neutral grey darker than bg)
    chroma = ref_rgba[:, :, :3].max(axis=2) - ref_rgba[:, :, :3].min(axis=2)
    is_floor_shadow = (ref_rgba[:, :, :3].mean(axis=2) > 0.58) & (chroma < 0.045) & (diff < 0.16)
    mask = (diff > 0.075) & (~is_floor_shadow)
    # Ignore watermark bottom-right corner & faint top-left studio vignette noise
    mask[: int(0.11 * h), int(0.77 * w) :] = False
    mask[int(0.92 * h) :, : int(0.15 * w)] = False
    return mask, bg


def bbox_y_span(mask: np.ndarray) -> tuple[int, int, int, int]:
    ys, xs = np.where(mask)
    if len(ys) == 0:
        return 0, mask.shape[0] - 1, 0, mask.shape[1] - 1
    return int(ys.min()), int(ys.max()), int(xs.min()), int(xs.max())


def shift_and_scale_rgba(img: np.ndarray, scale: float, cx_src: float, y0_src: float, cx_dst: float, y0_dst: float) -> np.ndarray:
    """Warp bottom-up RGBA using nearest/bilinear numpy sampling anchored at (cx, y0)."""
    h, w, _ = img.shape
    yy, xx = np.mgrid[0:h, 0:w].astype(np.float32)
    sx = (xx - cx_dst) / max(scale, 1e-4) + cx_src
    sy = (yy - y0_dst) / max(scale, 1e-4) + y0_src
    x0 = np.floor(sx).astype(np.int32)
    y0 = np.floor(sy).astype(np.int32)
    valid = (x0 >= 0) & (x0 < w - 1) & (y0 >= 0) & (y0 < h - 1)
    out = np.zeros_like(img)
    xv = np.clip(x0, 0, w - 2)
    yv = np.clip(y0, 0, h - 2)
    fx = (sx - xv)[:, :, None]
    fy = (sy - yv)[:, :, None]
    c00 = img[yv, xv]
    c10 = img[yv, xv + 1]
    c01 = img[yv + 1, xv]
    c11 = img[yv + 1, xv + 1]
    interp = (c00 * (1 - fx) + c10 * fx) * (1 - fy) + (c01 * (1 - fx) + c11 * fx) * fy
    out[valid] = interp[valid]
    return out


def compute_contour(mask: np.ndarray) -> np.ndarray:
    up = np.roll(mask, 1, axis=0)
    dn = np.roll(mask, -1, axis=0)
    lt = np.roll(mask, -1, axis=1)
    rt = np.roll(mask, 1, axis=1)
    interior = mask & up & dn & lt & rt
    edge = mask & (~interior)
    # Dilate 1px for crisp visibility in overlay
    return edge | np.roll(edge, 1, axis=0) | np.roll(edge, 1, axis=1)


def compute_iou(a: np.ndarray, b: np.ndarray) -> float:
    inter = np.logical_and(a, b).sum()
    union = np.logical_or(a, b).sum()
    return float(inter) / float(union) * 100.0 if union > 0 else 0.0


def pose_back_to_apose(arm_obj: bpy.types.Object, drop_deg: float) -> None:
    bpy.ops.object.select_all(action="DESELECT")
    arm_obj.select_set(True)
    bpy.context.view_layer.objects.active = arm_obj
    bpy.ops.object.mode_set(mode="POSE")
    hb = arm_obj.data.vrm_addon_extension.vrm1.humanoid.human_bones
    for side, sign in (("left", 1.0), ("right", -1.0)):
        bname = getattr(hb, f"{side}_upper_arm").node.bone_name
        if not bname or bname not in arm_obj.pose.bones:
            continue
        pb = arm_obj.pose.bones[bname]
        pb.rotation_mode = "QUATERNION"
        # Rotate downward from horizontal T-pose around world Y
        world_rot = Euler((0.0, sign * math.radians(drop_deg), 0.0), "XYZ").to_matrix().to_4x4()
        rest = pb.bone.matrix_local
        pb.rotation_quaternion = (rest.inverted() @ world_rot @ rest).to_quaternion()
    bpy.context.view_layer.update()
    bpy.ops.object.mode_set(mode="OBJECT")


def setup_scene_lighting(scene: bpy.types.Scene, res: int) -> bpy.types.Object:
    scene.render.engine = "BLENDER_EEVEE"
    scene.render.resolution_x = res
    scene.render.resolution_y = res
    scene.render.image_settings.file_format = "PNG"
    scene.render.film_transparent = True
    scene.view_settings.view_transform = "AgX"

    def add_area(name: str, loc: tuple[float, float, float], target: tuple[float, float, float], energy: float, size: float, col):
        ld = bpy.data.lights.new(name, type="AREA")
        ld.energy = energy
        ld.size = size
        ld.color = col
        lo = bpy.data.objects.new(name, ld)
        lo.location = Vector(loc)
        lo.rotation_euler = (Vector(target) - lo.location).to_track_quat("-Z", "Y").to_euler()
        scene.collection.objects.link(lo)

    add_area("KeySoft", (-1.5, -2.2, 2.2), (0.0, 0.0, 1.05), 110.0, 2.2, (1.0, 0.97, 0.95))
    add_area("FillSoft", (1.8, -1.9, 1.5), (0.0, 0.0, 1.00), 48.0, 2.4, (0.94, 0.96, 1.0))
    add_area("RimSoft", (0.2, 2.2, 2.2), (0.0, 0.0, 1.20), 82.0, 2.0, (1.0, 0.93, 0.97))

    cam_d = bpy.data.cameras.new("EvalCam")
    cam_d.lens = 85.0  # studio figure turnaround focal length matching ref sheets
    cam = bpy.data.objects.new("EvalCam", cam_d)
    scene.collection.objects.link(cam)
    scene.camera = cam
    return cam


def main() -> None:
    args = parse_args()
    out_dir = Path(args.out_dir).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    tmp_dir = out_dir / "_tmp"
    tmp_dir.mkdir(parents=True, exist_ok=True)

    clear_scene()
    ensure_vrm_addon()
    bpy.ops.import_scene.vrm(filepath=str(Path(args.vrm).resolve()))

    arm_obj = next(o for o in bpy.data.objects if o.type == "ARMATURE")
    pose_back_to_apose(arm_obj, args.arm_drop_deg)

    # Measure model Z height
    all_pts = []
    for o in bpy.data.objects:
        if o.type == "MESH":
            mw = o.matrix_world
            for v in o.data.vertices:
                all_pts.append((mw @ v.co).z)
    z_min, z_max = min(all_pts), max(all_pts)
    z_mid = 0.5 * (z_min + z_max)
    height = z_max - z_min
    dist = height * 2.92

    cam = setup_scene_lighting(bpy.context.scene, args.res)
    views = {
        "front": (0.0, -dist, z_mid),
        "left": (dist * 0.96, -dist * 0.28, z_mid),    # (5).png faces left (~74° profile)
        "right": (-dist * 0.88, -dist * 0.47, z_mid),  # (6).png faces right (~62° profile)
        "back": (0.0, dist, z_mid),
    }

    metrics: dict[str, dict[str, float]] = {}
    head_panels: list[np.ndarray] = []

    for vname, cpos in views.items():
        cam.location = Vector(cpos)
        cam.rotation_euler = (Vector((0.0, 0.0, z_mid)) - cam.location).to_track_quat("-Z", "Y").to_euler()
        raw_png = tmp_dir / f"ren_{vname}.png"
        bpy.context.scene.render.filepath = str(raw_png)
        bpy.ops.render.render(write_still=True)

        ref_path = Path(args.ref_dir) / REF_FILENAMES[vname]
        if not ref_path.is_file():
            raise FileNotFoundError(f"missing reference image for view '{vname}': {ref_path}")
        ren_rgba = load_image_rgba(str(raw_png), args.res)
        ref_rgba = load_image_rgba(str(ref_path), args.res)
        ref_mask, ref_bg = extract_ref_mask(ref_rgba)
        ren_mask = ren_rgba[:, :, 3] > 0.45

        ry0, ry1, rx0, rx1 = bbox_y_span(ref_mask)
        ny0, ny1, nx0, nx1 = bbox_y_span(ren_mask)
        ref_h = max(1, ry1 - ry0)
        ren_h = max(1, ny1 - ny0)

        # Register boots-bottom (y0) & horizontal center across body waist/shoulders to ref
        scale = float(ref_h) / float(ren_h)
        # Anchor horizontal center using torso band (0.45..0.75 of height) for stability
        ref_torso = ref_mask[int(ry0 + 0.45 * ref_h) : int(ry0 + 0.75 * ref_h), :]
        ren_torso = ren_mask[int(ny0 + 0.45 * ren_h) : int(ny0 + 0.75 * ren_h), :]
        ref_cx = float(np.where(ref_torso)[1].mean()) if ref_torso.any() else 0.5 * (rx0 + rx1)
        ren_cx = float(np.where(ren_torso)[1].mean()) if ren_torso.any() else 0.5 * (nx0 + nx1)

        # Grid-refine tiny dx/scale offsets using full-body IoU (bounds tight so head differences stay real!)
        best_iou = -1.0
        best_params = (scale, ref_cx)
        for ds in (0.98, 1.00, 1.02):
            for dx in (-4, 0, 4):
                cand = shift_and_scale_rgba(ren_rgba, scale * ds, ren_cx, ny0, ref_cx + dx, ry0)
                ciou = compute_iou(ref_mask, cand[:, :, 3] > 0.45)
                if ciou > best_iou:
                    best_iou = ciou
                    best_params = (scale * ds, ref_cx + dx)
        opt_scale, opt_cx = best_params
        warped = shift_and_scale_rgba(ren_rgba, opt_scale, ren_cx, ny0, opt_cx, ry0)
        w_mask = warped[:, :, 3] > 0.45

        full_iou = compute_iou(ref_mask, w_mask)
        # Head + hair + horns + ears upper 30% crop (Z > 0.70 * height)
        hy0 = int(ry0 + 0.70 * ref_h)
        head_iou = compute_iou(ref_mask[hy0:, :], w_mask[hy0:, :])

        # Composite render over matching studio background
        alpha = warped[:, :, 3:4]
        ren_comp = warped[:, :, :3] * alpha + ref_bg[None, None, :] * (1.0 - alpha)

        # Head RGB MAE / PSNR on overlapping pixels
        overlap = ref_mask[hy0:, :] & w_mask[hy0:, :]
        if overlap.any():
            diff = np.abs(ref_rgba[hy0:, :, :3][overlap] - ren_comp[hy0:, :][overlap])
            mae = float(diff.mean())
            mse = float((diff * diff).mean())
            psnr = 10.0 * math.log10(1.0 / max(mse, 1e-8))
        else:
            mae, psnr = 1.0, 0.0

        metrics[vname] = {
            "full_iou": round(full_iou, 2),
            "head_iou": round(head_iou, 2),
            "head_mae": round(mae, 4),
            "head_psnr": round(psnr, 2),
        }
        print(
            f"[align_eval] {vname:5s}: full_iou={full_iou:6.2f}%  "
            f"head_iou={head_iou:6.2f}%  head_mae={mae:.4f}  psnr={psnr:.2f} dB"
        )

        # Build 3-panel sheet: [Reference | Render | Contour Overlay (Green=Ref, Magenta=Render)]
        ov = 0.5 * ref_rgba[:, :, :3] + 0.5 * ren_comp
        rc = compute_contour(ref_mask)
        nc = compute_contour(w_mask)
        ov[rc] = np.array([0.08, 0.92, 0.25], dtype=np.float32)
        ov[nc] = np.array([0.96, 0.12, 0.85], dtype=np.float32)
        ov[rc & nc] = np.array([1.0, 0.96, 0.15], dtype=np.float32)

        sheet = np.ones((args.res, args.res * 3, 4), dtype=np.float32)
        sheet[:, : args.res, :3] = ref_rgba[:, :, :3]
        sheet[:, args.res : args.res * 2, :3] = ren_comp
        sheet[:, args.res * 2 :, :3] = ov
        save_image_rgba(sheet, out_dir / f"align_{vname}.png")

        # Save tight head zoom pair for summary stack using fixed tile size across all 4 views
        hw = int(args.res * 0.34)
        hx0 = max(0, int(opt_cx - hw * 0.5))
        hx1 = min(args.res, hx0 + hw)
        hy_lo = max(0, int(ry0 + 0.69 * ref_h))
        hy_hi = min(args.res, hy_lo + hw)
        tile = np.ones((hw, hw * 3, 4), dtype=np.float32)
        cw = min(hx1 - hx0, hw)
        ch = min(hy_hi - hy_lo, hw)
        tile[:ch, :cw, :3] = ref_rgba[hy_lo : hy_lo + ch, hx0 : hx0 + cw, :3]
        tile[:ch, hw : hw + cw, :3] = ren_comp[hy_lo : hy_lo + ch, hx0 : hx0 + cw, :3]
        tile[:ch, hw * 2 : hw * 2 + cw, :3] = ov[hy_lo : hy_lo + ch, hx0 : hx0 + cw, :3]
        head_panels.append(tile)

    # Stack 4 head-zoom panels vertically
    stacked = np.concatenate(head_panels[::-1], axis=0)  # bottom-up so front is at top
    save_image_rgba(stacked, out_dir / "align_head_zoom.png")

    avg_full = sum(m["full_iou"] for m in metrics.values()) / len(metrics)
    avg_head = sum(m["head_iou"] for m in metrics.values()) / len(metrics)
    metrics["average"] = {"full_iou": round(avg_full, 2), "head_iou": round(avg_head, 2)}
    (out_dir / "metrics.json").write_text(json.dumps(metrics, indent=2), encoding="utf-8")
    print(f"[align_eval] AVERAGE: full_iou={avg_full:.2f}%  head_iou={avg_head:.2f}%")

    for p in tmp_dir.glob("*"):
        p.unlink()
    tmp_dir.rmdir()


if __name__ == "__main__":
    main()
