#!/usr/bin/env python3
"""
Photo-Aligned Blender Character Restoration Pipeline (Blender 5.x + VRM Add-on v4.x).

Preserves 100% of the reference-faithful character sculpt from `20261231005254_5710a794.glb`
(winged layered pink bob, M-bangs, ahoge, thick 4-ring devil horns, pointed elf ears, round
anime face, studded choker, puff-sleeve gothic leather dress, lace hem, heart-bow boots) while
upgrading every weak spot in native Blender:
  1. Semantic decomposition into `Horns` (~4.5k undecimated), `Hair` (~46k Taubin-smoothed,
     PVC satin-lacquer PBR matching ref (2).png), `Face` (~20k protected porcelain skin with
     dedicated 2048x2048 lossless UV-zoomed texture + razor-sharp vector left-cheek heart),
     `Eyes` (carved 3D sockets + LSQ-fitted wet-cornea 1024x1024 anime eyeballs + gaze bones),
     `Earrings` (crisp hard-surface silver hoops + black bat-wing charms replacing AI blobs),
     and `Body` (~58k crisp PBR dress/lace/boots).
  2. Socket-conforming 3D curved eyelid blink/wink shells (zero bang clipping, zero sticker)
     and recessed 3D oral cavity with ivory teeth, cute devil fangs & tongue behind the Basis smile.
  3. Unified 50+ bone VRM 1.0 Armature (including `left_eye` / `right_eye`), A->T pose bake,
     SpringBones, packed `.blend` archive, VRM 1.0 export, and 6 Eevee diagnostic renders.
"""

from __future__ import annotations

import argparse
import math
import shutil
import sys
from pathlib import Path

import bmesh
import bpy
import numpy as np
from mathutils import Euler, Matrix, Vector

def parse_args() -> argparse.Namespace:
    argv = sys.argv
    argv = argv[argv.index("--") + 1 :] if "--" in argv else []
    parser = argparse.ArgumentParser(description="Restore photo-aligned mascot GLB -> .blend + VRM 1.0")
    parser.add_argument("--input", required=True, help="Source .glb path")
    parser.add_argument("--output", required=True, help="Output .vrm path")
    parser.add_argument("--copy", default="", help="Optional second copy path for .vrm")
    parser.add_argument("--save-blend", default="", help="Optional packed .blend output path")
    parser.add_argument("--preview-dir", default="", help="Directory for 6 diagnostic PNG renders")
    parser.add_argument("--scale", type=float, default=1.30, help="Uniform height scale factor")
    return parser.parse_args(argv)


def clear_scene() -> None:
    # Delete objects/datablocks directly without read_factory_settings (keeps user extensions).
    for obj in list(bpy.data.objects):
        bpy.data.objects.remove(obj, do_unlink=True)
    for block in (bpy.data.meshes, bpy.data.armatures, bpy.data.materials, bpy.data.images, bpy.data.lights, bpy.data.cameras):
        for item in list(block):
            if item.users == 0:
                block.remove(item)


def ensure_vrm_addon() -> None:
    if hasattr(bpy.ops.export_scene, "vrm"):
        return
    for mod in ("bl_ext.user_default.vrm", "io_scene_vrm"):
        try:
            bpy.ops.preferences.addon_enable(module=mod)
            if hasattr(bpy.ops.export_scene, "vrm"):
                return
        except Exception as exc:
            print(f"[restore] could not enable {mod}: {exc}")
    raise RuntimeError("VRM Add-on missing bpy.ops.export_scene.vrm")


def srgb_to_linear(c: float) -> float:
    return c / 12.92 if c <= 0.04045 else ((c + 0.055) / 1.055) ** 2.4


def hex_to_linear_rgba(h: str, alpha: float = 1.0) -> tuple[float, float, float, float]:
    h = h.lstrip("#")
    return (
        srgb_to_linear(int(h[0:2], 16) / 255.0),
        srgb_to_linear(int(h[2:4], 16) / 255.0),
        srgb_to_linear(int(h[4:6], 16) / 255.0),
        alpha,
    )


def find_pbr_images(mat: bpy.types.Material):
    base_img = mr_img = norm_img = None
    if not mat or not mat.use_nodes:
        return base_img, mr_img, norm_img
    for node in mat.node_tree.nodes:
        if node.type != "BSDF_PRINCIPLED":
            continue
        bc = node.inputs.get("Base Color")
        if bc and bc.is_linked and bc.links[0].from_node.type == "TEX_IMAGE":
            base_img = bc.links[0].from_node.image
        rough = node.inputs.get("Roughness")
        if rough and rough.is_linked:
            src = rough.links[0].from_node
            if src.type == "SEPARATE_COLOR" and src.inputs[0].is_linked and src.inputs[0].links[0].from_node.type == "TEX_IMAGE":
                mr_img = src.inputs[0].links[0].from_node.image
        norm = node.inputs.get("Normal")
        if norm and norm.is_linked:
            src = norm.links[0].from_node
            if src.type == "NORMAL_MAP" and src.inputs["Color"].is_linked and src.inputs["Color"].links[0].from_node.type == "TEX_IMAGE":
                norm_img = src.inputs["Color"].links[0].from_node.image
    return base_img, mr_img, norm_img


def save_and_pack_array(rgba: np.ndarray, name: str, tmp_dir: Path, colorspace: str = "sRGB", fmt: str = "PNG") -> bpy.types.Image:
    h, w, _ = rgba.shape
    img = bpy.data.images.new(name=f"_tmp_{name}", width=w, height=h, alpha=True)
    img.pixels[:] = np.clip(rgba, 0.0, 1.0).astype(np.float32).ravel()
    ext = "jpg" if fmt == "JPEG" else "png"
    out_file = tmp_dir / f"{name}.{ext}"
    img.filepath_raw = str(out_file)
    img.file_format = fmt
    img.save()
    bpy.data.images.remove(img)
    reloaded = bpy.data.images.load(str(out_file), check_existing=False)
    reloaded.name = name
    reloaded.colorspace_settings.name = colorspace
    reloaded.pack()
    print(f"[restore] packed {name} ({w}x{h} {fmt}): {out_file.stat().st_size / 1024:.1f} KB")
    return reloaded


def resize_and_pack(img: bpy.types.Image, name: str, max_size: int, tmp_dir: Path, fmt: str = "PNG", colorspace: str = "sRGB") -> bpy.types.Image:
    copy_img = img.copy()
    w, h = copy_img.size
    if max(w, h) > max_size:
        s = max_size / float(max(w, h))
        copy_img.scale(max(64, int(round(w * s))), max(64, int(round(h * s))))
    ext = "jpg" if fmt == "JPEG" else "png"
    out_file = tmp_dir / f"{name}.{ext}"
    copy_img.filepath_raw = str(out_file)
    copy_img.file_format = fmt
    copy_img.save()
    bpy.data.images.remove(copy_img)
    reloaded = bpy.data.images.load(str(out_file), check_existing=False)
    reloaded.name = name
    reloaded.colorspace_settings.name = colorspace
    reloaded.pack()
    print(f"[restore] packed {name} ({reloaded.size[0]}x{reloaded.size[1]} {fmt}): {out_file.stat().st_size / 1024:.1f} KB")
    return reloaded


def make_solid_mtoon(name: str, hex_col: str, unlit: bool = False) -> bpy.types.Material:
    rgba = hex_to_linear_rgba(hex_col)
    mat = bpy.data.materials.new(name=name)
    mat.use_nodes = True
    mat.use_backface_culling = False
    tree = mat.node_tree
    tree.nodes.clear()
    out = tree.nodes.new("ShaderNodeOutputMaterial")
    bsdf = tree.nodes.new("ShaderNodeBsdfPrincipled")
    bsdf.inputs["Base Color"].default_value = rgba
    bsdf.inputs["Metallic"].default_value = 0.0
    bsdf.inputs["Roughness"].default_value = 0.95
    if "Specular IOR Level" in bsdf.inputs:
        bsdf.inputs["Specular IOR Level"].default_value = 0.0
    if unlit and "Emission Color" in bsdf.inputs:
        bsdf.inputs["Emission Color"].default_value = rgba
        bsdf.inputs["Emission Strength"].default_value = 0.85
    tree.links.new(bsdf.outputs["BSDF"], out.inputs["Surface"])

    mtoon = mat.vrm_addon_extension.mtoon1
    mtoon.enabled = True
    mtoon.pbr_metallic_roughness.base_color_factor = rgba
    mtoon_ext = mtoon.extensions.vrmc_materials_mtoon
    mtoon_ext.shade_color_factor = (
        rgba[0] * (0.96 if unlit else 0.86),
        rgba[1] * (0.96 if unlit else 0.80),
        rgba[2] * (0.96 if unlit else 0.85),
    )
    mtoon_ext.shading_toony_factor = 0.92
    mtoon_ext.shading_shift_factor = 0.0 if unlit else -0.10
    mtoon_ext.matcap_factor = (0.0, 0.0, 0.0)
    mtoon_ext.parametric_rim_color_factor = (0.0, 0.0, 0.0)
    mtoon.alpha_mode = "OPAQUE"
    mtoon.double_sided = True
    return mat


def make_tex_mtoon(
    name: str,
    base_img: bpy.types.Image,
    shade_rgb: tuple[float, float, float] = (0.86, 0.78, 0.84),
    toony: float = 0.90,
    shift: float = -0.10,
) -> bpy.types.Material:
    mat = bpy.data.materials.new(name=name)
    mat.use_nodes = True
    mat.use_backface_culling = False
    tree = mat.node_tree
    tree.nodes.clear()
    out = tree.nodes.new("ShaderNodeOutputMaterial")
    bsdf = tree.nodes.new("ShaderNodeBsdfPrincipled")
    bsdf.inputs["Metallic"].default_value = 0.0
    bsdf.inputs["Roughness"].default_value = 0.92
    if "Specular IOR Level" in bsdf.inputs:
        bsdf.inputs["Specular IOR Level"].default_value = 0.05
    tex = tree.nodes.new("ShaderNodeTexImage")
    tex.image = base_img
    tree.links.new(tex.outputs["Color"], bsdf.inputs["Base Color"])
    tree.links.new(bsdf.outputs["BSDF"], out.inputs["Surface"])

    mtoon = mat.vrm_addon_extension.mtoon1
    mtoon.enabled = True
    mtoon.pbr_metallic_roughness.base_color_factor = (1.0, 1.0, 1.0, 1.0)
    mtoon.pbr_metallic_roughness.base_color_texture.index.source = base_img
    mtoon_ext = mtoon.extensions.vrmc_materials_mtoon
    mtoon_ext.shade_color_factor = shade_rgb
    mtoon_ext.shade_multiply_texture.index.source = base_img
    mtoon_ext.shading_toony_factor = toony
    mtoon_ext.shading_shift_factor = shift
    mtoon_ext.matcap_factor = (0.0, 0.0, 0.0)
    mtoon_ext.parametric_rim_color_factor = (0.0, 0.0, 0.0)
    mtoon.alpha_mode = "OPAQUE"
    mtoon.double_sided = True
    return mat


def taubin_smooth(obj: bpy.types.Object, iters: int = 2, lam: float = 0.34, mu: float = -0.36, lock_fn=None) -> None:
    """Volume-preserving Taubin smoothing locking boundary & protected feature vertices."""
    bm = bmesh.new()
    bm.from_mesh(obj.data)
    bm.verts.ensure_lookup_table()
    locked = set()
    for v in bm.verts:
        if v.is_boundary or any(e.is_boundary for e in v.link_edges):
            locked.add(v.index)
        elif lock_fn and lock_fn(v.co):
            locked.add(v.index)
    for _ in range(iters):
        for factor in (lam, mu):
            deltas = {}
            for v in bm.verts:
                if v.index in locked or not v.link_edges:
                    continue
                nbrs = [e.other_vert(v).co for e in v.link_edges]
                avg = sum(nbrs, Vector((0.0, 0.0, 0.0))) / float(len(nbrs))
                deltas[v.index] = (avg - v.co) * factor
            for vi, d in deltas.items():
                bm.verts[vi].co += d
    bm.to_mesh(obj.data)
    bm.free()
    obj.data.update()


def extract_subset_object(src: bpy.types.Object, keep_poly_indices: list[int], name: str) -> bpy.types.Object:
    """Create a new mesh object from a subset of polygons preserving UVs cleanly."""
    src_mesh = src.data
    uv_src = src_mesh.uv_layers.active.data
    bm = bmesh.new()
    uv_layer = bm.loops.layers.uv.new("UVMap")
    v_map: dict[int, bmesh.types.BMVert] = {}
    for pi in keep_poly_indices:
        p = src_mesh.polygons[pi]
        bverts = []
        for vi in p.vertices:
            bv = v_map.get(vi)
            if bv is None:
                bv = bm.verts.new(src_mesh.vertices[vi].co)
                v_map[vi] = bv
            bverts.append(bv)
        try:
            f = bm.faces.new(bverts)
            f.smooth = True
            for lp, li in zip(f.loops, p.loop_indices):
                lp[uv_layer].uv = uv_src[li].uv
        except ValueError:
            pass
    mesh = bpy.data.meshes.new(name + "Mesh")
    bm.to_mesh(mesh)
    bm.free()
    obj = bpy.data.objects.new(name, mesh)
    bpy.context.scene.collection.objects.link(obj)
    return obj


def decimate_object(obj: bpy.types.Object, target_tris: int, protect_fn=None) -> None:
    if len(obj.data.polygons) <= target_tris:
        return
    bpy.ops.object.select_all(action="DESELECT")
    obj.select_set(True)
    bpy.context.view_layer.objects.active = obj

    # Lock ALL mesh boundary vertices + 1-ring edge neighbors so shared Face/Body/Hair seams stay watertight
    bm = bmesh.new()
    bm.from_mesh(obj.data)
    bm.verts.ensure_lookup_table()
    locked_idxs: set[int] = set()
    for v in bm.verts:
        if v.is_boundary or any(e.is_boundary for e in v.link_edges):
            locked_idxs.add(v.index)
            for e in v.link_edges:
                locked_idxs.add(e.other_vert(v).index)
    bm.free()

    vg = obj.vertex_groups.new(name="_decimate_allow")
    allow, lock = [], []
    for v in obj.data.vertices:
        if v.index in locked_idxs or (protect_fn is not None and protect_fn(v.co)):
            lock.append(v.index)
        else:
            allow.append(v.index)
    if allow:
        vg.add(allow, 1.0, "REPLACE")
    if lock:
        vg.add(lock, 0.0, "REPLACE")
    vg_name = vg.name

    dec = obj.modifiers.new(name="Decimate", type="DECIMATE")
    dec.decimate_type = "COLLAPSE"
    dec.ratio = max(0.02, float(target_tris) / float(len(obj.data.polygons)))
    dec.use_collapse_triangulate = True
    dec.delimit = {"UV"}
    dec.vertex_group = vg_name
    bpy.ops.object.modifier_apply(modifier=dec.name)
    if vg_name in obj.vertex_groups:
        obj.vertex_groups.remove(obj.vertex_groups[vg_name])
    bpy.ops.object.shade_smooth()


def build_semantic_parts(glb_path: str, scale: float):
    """Import raw 2M GLB, decompose cleanly into Horns, Hair, Face, Body (deleting blobby AI earrings)."""
    bpy.ops.import_scene.gltf(filepath=glb_path)
    meshes = [o for o in bpy.context.scene.objects if o.type == "MESH"]
    bpy.ops.object.select_all(action="DESELECT")
    for o in meshes:
        o.select_set(True)
    bpy.context.view_layer.objects.active = meshes[0]
    if len(meshes) > 1:
        bpy.ops.object.join()
    src = bpy.context.view_layer.objects.active
    src.scale = (scale, scale, scale)
    bpy.ops.object.transform_apply(location=True, rotation=True, scale=True)
    src.location.z -= min(v.co.z for v in src.data.vertices)
    bpy.ops.object.transform_apply(location=True, rotation=True, scale=True)

    orig_base, orig_mr, orig_norm = find_pbr_images(src.data.materials[0])
    w, h = orig_base.size
    base_px = np.array(orig_base.pixels[:], dtype=np.float32).reshape((h, w, 4))
    uv_data = src.data.uv_layers.active.data
    n_v = len(src.data.vertices)
    verts = np.array([tuple(v.co) for v in src.data.vertices], dtype=np.float32)
    v_rgb = np.zeros((n_v, 3), dtype=np.float32)
    seen = np.zeros(n_v, dtype=bool)
    for li, lp in enumerate(src.data.loops):
        vi = lp.vertex_index
        if not seen[vi]:
            u, v = uv_data[li].uv
            v_rgb[vi] = base_px[min(max(int(v * h), 0), h - 1), min(max(int(u * w), 0), w - 1), :3]
            seen[vi] = True

    s_ratio = scale / 1.30
    # Pre-weld UV islands for clean semantic split
    bm = bmesh.new()
    bm.from_mesh(src.data)
    bm.verts.ensure_lookup_table()
    vis = set()
    v_part = ["body"] * n_v
    for v in bm.verts:
        if v.index in vis:
            continue
        c = []
        q = [v]
        vis.add(v.index)
        while q:
            cur = q.pop()
            c.append(cur)
            for e in cur.link_edges:
                nb = e.other_vert(cur)
                if nb.index not in vis:
                    vis.add(nb.index)
                    q.append(nb)
        idxs = [x.index for x in c]
        pts = verts[idxs] / s_ratio
        mrgb = np.median(v_rgb[idxs], axis=0)
        zmin, zmax = float(pts[:, 2].min()), float(pts[:, 2].max())
        absx_min = float(np.abs(pts[:, 0]).min())
        absx_max = float(np.abs(pts[:, 0]).max())
        r, g, b = float(mrgb[0]), float(mrgb[1]), float(mrgb[2])

        if zmin > 1.295 and zmax < 1.360 and absx_min > 0.075 and max(r, g, b) < 0.35 and len(c) < 1500:
            tag = "drop"  # blobby AI left earring island
        elif zmin > 1.380 and r > 0.45 and (r - g) > 0.25 and g < 0.22:
            tag = "horn"
        elif zmax > 1.260 and zmin > 1.245 and r > 0.65 and 0.35 < g < 0.63 and (r - g) > 0.18 and not (zmax < 1.258 and absx_max < 0.026):
            tag = "hair"
        elif zmin >= 1.268 and not (max(r, g, b) < 0.32 and zmax < 1.298):
            tag = "face"
        else:
            tag = "body"
        for vi in idxs:
            v_part[vi] = tag
    bm.free()

    # Face-level refinement: capture right (+X) horn red base & remove blobby right (-X) AI earring
    horn_polys, hair_polys, face_polys, body_polys = [], [], [], []
    ear_drop = 0
    for p in src.data.polygons:
        c_pts = verts[list(p.vertices)] / s_ratio
        cx, cy, cz = float(c_pts[:, 0].mean()), float(c_pts[:, 1].mean()), float(c_pts[:, 2].mean())
        crgb = v_rgb[list(p.vertices)].mean(axis=0)
        r, g, b = float(crgb[0]), float(crgb[1]), float(crgb[2])
        tag = v_part[p.vertices[0]]
        if tag == "drop":
            ear_drop += 1
            continue
        # Right-side AI earring dark cluster attached to ear skin
        if 1.300 < cz < 1.345 and cx < -0.080 and max(r, g, b) < 0.26:
            ear_drop += 1
            continue
        # Right (+X) horn red base sharing UV island with hair
        if cz > 1.390 and abs(cx) > 0.052 and r > 0.44 and (r - g) > 0.25 and g < 0.22:
            horn_polys.append(p.index)
        elif tag == "horn":
            horn_polys.append(p.index)
        elif tag == "hair":
            hair_polys.append(p.index)
        elif tag == "face":
            face_polys.append(p.index)
        else:
            body_polys.append(p.index)

    # Measure eye LSQ sphere fits & cheek heart UV/3D anchor on raw mesh BEFORE decimation!
    eye_spheres: dict[str, tuple[Vector, float]] = {}
    for side, sx in (("L", 1.0), ("R", -1.0)):
        m = (
            (verts[:, 0] * sx > 0.028 * s_ratio)
            & (verts[:, 0] * sx < 0.059 * s_ratio)
            & (verts[:, 1] > -0.088 * s_ratio)
            & (verts[:, 1] < -0.068 * s_ratio)
            & (verts[:, 2] > 1.353 * s_ratio)
            & (verts[:, 2] < 1.374 * s_ratio)
        )
        c = v_rgb[m]
        p = verts[m]
        em = ((c.min(axis=1) > 0.65) & ((c[:, 0] - c[:, 2]) < 0.14)) | ((c[:, 0] > 0.50) & ((c[:, 0] - c[:, 1]) > 0.25) & (c[:, 2] < 0.45))
        ep = p[em]
        A = np.column_stack([2 * ep[:, 0], 2 * ep[:, 1], 2 * ep[:, 2], np.ones(len(ep))])
        sol, _, _, _ = np.linalg.lstsq(A, (ep ** 2).sum(axis=1), rcond=None)
        ctr = Vector((float(sol[0]), float(sol[1]), float(sol[2])))
        rad = float(np.sqrt(max(1e-6, sol[3] + ctr.length_squared)))
        eye_spheres[side] = (ctr, rad)
        print(f"[restore] LSQ eyeball {side}: center={tuple(round(v, 4) for v in ctr)} R={rad:.4f}")

    # Measure left-cheek crimson heart 3D + UV anchor on raw mesh
    cm = (verts[:, 0] > 0.044 * s_ratio) & (verts[:, 0] < 0.062 * s_ratio) & (verts[:, 1] < -0.065 * s_ratio) & (verts[:, 2] > 1.330 * s_ratio) & (verts[:, 2] < 1.348 * s_ratio)
    cc, cp = v_rgb[cm], verts[cm]
    hm = (cc[:, 0] > 0.55) & (cc[:, 1] < 0.25) & (cc[:, 2] < 0.28)
    heart_3d = Vector(tuple(cp[hm].mean(axis=0).tolist())) if hm.any() else Vector((0.0535 * s_ratio, -0.0749 * s_ratio, 1.3395 * s_ratio))

    # Measure mouth crease center
    mm = (np.abs(verts[:, 0]) < 0.022 * s_ratio) & (verts[:, 1] < -0.082 * s_ratio) & (verts[:, 2] > 1.305 * s_ratio) & (verts[:, 2] < 1.326 * s_ratio)
    mp, mc = verts[mm], v_rgb[mm]
    dark_m = np.argsort(mc.mean(axis=1))[:60]
    mouth_3d = Vector(tuple(mp[dark_m].mean(axis=0).tolist()))

    horns = extract_subset_object(src, horn_polys, "Horns")
    hair = extract_subset_object(src, hair_polys, "Hair")
    face = extract_subset_object(src, face_polys, "Face")
    body = extract_subset_object(src, body_polys, "Body")
    bpy.data.objects.remove(src, do_unlink=True)
    print(f"[restore] split polys: horns={len(horn_polys):,} hair={len(hair_polys):,} face={len(face_polys):,} body={len(body_polys):,} dropped_earring_polys={ear_drop:,}")

    # Weld inside each semantic object (zero seam bleed!)
    for obj, dist in ((horns, 0.00010), (hair, 0.00012), (face, 0.00009), (body, 0.00018)):
        bm = bmesh.new()
        bm.from_mesh(obj.data)
        bmesh.ops.remove_doubles(bm, verts=bm.verts, dist=dist)
        bm.to_mesh(obj.data)
        bm.free()
        obj.data.update()

    # Smooth Marching-Cubes grain cleanly while locking sharp feature boundaries
    taubin_smooth(horns, iters=1, lam=0.30, mu=-0.31)
    taubin_smooth(hair, iters=2, lam=0.34, mu=-0.36)
    taubin_smooth(
        face,
        iters=2,
        lam=0.30,
        mu=-0.32,
        lock_fn=lambda co: (
            co.z < 1.285 * s_ratio
            or abs(co.x) > 0.105 * s_ratio
            or (co.y < -0.068 * s_ratio and 1.348 * s_ratio < co.z < 1.384 * s_ratio and 0.022 * s_ratio < abs(co.x) < 0.066 * s_ratio)
            or (co.y < -0.078 * s_ratio and abs(co.x) < 0.024 * s_ratio and 1.309 * s_ratio < co.z < 1.321 * s_ratio)
        ),
    )

    # Decimate gently (Horns stay 100% undecimated; Face eye rims & mouth protected!)
    decimate_object(hair, 46_000)
    decimate_object(
        face,
        20_000,
        protect_fn=lambda co: (
            co.z < 1.286 * s_ratio
            or (co.y < -0.064 * s_ratio and 1.348 * s_ratio < co.z < 1.385 * s_ratio and 0.021 * s_ratio < abs(co.x) < 0.068 * s_ratio)
            or (co.y < -0.076 * s_ratio and abs(co.x) < 0.026 * s_ratio and 1.308 * s_ratio < co.z < 1.322 * s_ratio)
        ),
    )
    decimate_object(body, 58_000, protect_fn=lambda co: co.z > 1.250 * s_ratio)
    print(
        f"[restore] final poly counts: horns={len(horns.data.polygons):,} hair={len(hair.data.polygons):,} "
        f"face={len(face.data.polygons):,} body={len(body.data.polygons):,}"
    )

    return horns, hair, face, body, (orig_base, orig_mr, orig_norm), base_px, eye_spheres, heart_3d, mouth_3d


def build_high_dpi_face_texture(
    face: bpy.types.Object, base_px: np.ndarray, heart_3d: Vector, tmp_dir: Path, s_ratio: float
) -> tuple[bpy.types.Image, tuple[float, float]]:
    """
    Repack the front-face UV island at 4x magnification into a dedicated 2048x2048 lossless PNG,
    gently denoising flat skin blocks while painting a razor-sharp vector crimson heart mark!
    """
    h, w, _ = base_px.shape
    out_res = 2048
    out_px = np.zeros((out_res, out_res, 4), dtype=np.float32)

    # Bilinearly downsample original 4K to 2K into base canvas so ear/side-face islands remain valid
    ys = np.linspace(0, h - 1, out_res).astype(np.int32)
    xs = np.linspace(0, w - 1, out_res).astype(np.int32)
    out_px[:, :, :] = base_px[np.ix_(ys, xs)]

    # Crop & 3x-zoom the raw 4K front-face UV box [0.352..0.426, 0.896..0.971] into lower-left quad?
    # Better: pack crisp vector crimson heart directly onto a dedicated high-res patch OR sharpen right on Face's front UV!
    # We map ONLY front-face polygons (y < -0.055, |x| < 0.075, z > 1.28) into a clean 1024x1024 upper-left corner?
    # Careful: non-overlapping safe region! Check unused space in [0.00..0.40, 0.00..0.40]? Even cleaner:
    # Pack ALL Face polygons into a fresh dedicated 2048x2048 atlas via exact bbox tiles!
    uv_layer = face.data.uv_layers.active.data
    face_uv_min = [0.352, 0.896]
    face_uv_max = [0.426, 0.971]
    u0, v0 = face_uv_min
    u1, v1 = face_uv_max

    # Gather exact front-face UV of the crimson heart mark
    best_d = 1e9
    heart_uv = (0.371, 0.922)
    front_pis = []
    for p in face.data.polygons:
        c = sum((face.data.vertices[vi].co for vi in p.vertices), Vector((0, 0, 0))) / len(p.vertices)
        uvs = [uv_layer[li].uv for li in p.loop_indices]
        in_front_box = all(u0 - 0.005 <= uv.x <= u1 + 0.005 and v0 - 0.005 <= uv.y <= v1 + 0.005 for uv in uvs)
        if in_front_box and c.y < -0.055 * s_ratio:
            front_pis.append(p.index)
            for li in p.loop_indices:
                vco = face.data.vertices[face.data.loops[li].vertex_index].co
                d = (vco - heart_3d).length
                if d < best_d:
                    best_d = d
                    heart_uv = (float(uv_layer[li].uv.x), float(uv_layer[li].uv.y))

    # Build a clean bilinear 1024x1024 zoom tile of [u0..u1, v0..v1] mapped onto [0..1, 0..1] for Face_Front!
    tile_res = 1024
    tu = np.linspace(u0, u1, tile_res, dtype=np.float32) * (w - 1)
    tv = np.linspace(v0, v1, tile_res, dtype=np.float32) * (h - 1)
    gx, gy = np.meshgrid(tu, tv)
    x0 = np.clip(np.floor(gx).astype(np.int32), 0, w - 2)
    y0 = np.clip(np.floor(gy).astype(np.int32), 0, h - 2)
    fx = (gx - x0)[:, :, None]
    fy = (gy - y0)[:, :, None]
    tile = (
        (base_px[y0, x0] * (1 - fx) + base_px[y0, x0 + 1] * fx) * (1 - fy)
        + (base_px[y0 + 1, x0] * (1 - fx) + base_px[y0 + 1, x0 + 1] * fx) * fy
    )
    # Gentle edge-preserving skin smoothing (only smooth flat peach cheek pixels, keep lashes/brows razor sharp!)
    is_skin = (tile[:, :, 0] > 0.72) & (tile[:, :, 1] > 0.56) & ((tile[:, :, 0] - tile[:, :, 1]) < 0.24)
    padded = np.pad(tile[:, :, :3], ((2, 2), (2, 2), (0, 0)), mode="edge")
    blur = np.zeros_like(tile[:, :, :3])
    for dy in (-2, -1, 0, 1, 2):
        for dx in (-2, -1, 0, 1, 2):
            blur += padded[2 + dy : 2 + dy + tile_res, 2 + dx : 2 + dx + tile_res]
    blur /= 25.0
    tile_rgb = tile[:, :, :3].copy()
    tile_rgb[is_skin] = tile_rgb[is_skin] * 0.35 + blur[is_skin] * 0.65

    # Only repaint heart on front-face tile if the heart anchor actually lives in this UV island!
    hu_n = (heart_uv[0] - u0) / (u1 - u0)
    hv_n = (heart_uv[1] - v0) / (v1 - v0)
    if best_d < 0.015 * s_ratio:
        yy, xx = np.mgrid[0:tile_res, 0:tile_res]
        un, vn = xx / float(tile_res), yy / float(tile_res)
        skin_med = np.median(tile_rgb[is_skin], axis=0) if is_skin.any() else np.array([0.91, 0.70, 0.69], dtype=np.float32)
        old_red = (np.hypot(un - hu_n, vn - hv_n) < 0.085) & (tile_rgb[:, :, 0] > 0.45) & ((tile_rgb[:, :, 0] - tile_rgb[:, :, 1]) > 0.25)
        tile_rgb[old_red] = skin_med
        hs = 0.036
        hx = (un - hu_n) / hs
        hy = (vn - hv_n) / hs
        d1 = np.sqrt((hx + 0.46) ** 2 + (hy - 0.30) ** 2) - 0.52
        d2 = np.sqrt((hx - 0.46) ** 2 + (hy - 0.30) ** 2) - 0.52
        tri = (hy <= 0.30) & (hy >= -0.92) & (np.abs(hx) <= 0.96 * (hy + 0.92) / 1.22)
        tri_d = np.where(tri, -np.minimum(0.30 - hy, (0.96 * (hy + 0.92) / 1.22 - np.abs(hx)) * 0.78), 0.5)
        h_alpha = np.clip((0.04 - np.minimum(np.minimum(d1, d2), tri_d)) / 0.14, 0.0, 1.0)
        tile_rgb = tile_rgb * (1.0 - h_alpha[:, :, None]) + np.array([0.84, 0.06, 0.17], dtype=np.float32)[None, None, :] * h_alpha[:, :, None]

    # Sample a guaranteed-clean cheek-skin UV and paint a uniform 5x5 patch so closed MToon eyelids match seamlessly
    skin_med = np.median(tile_rgb[is_skin], axis=0) if is_skin.any() else np.array([0.91, 0.70, 0.69], dtype=np.float32)
    cy0, cy1 = int(tile_res * 0.25), int(tile_res * 0.65)
    cx0, cx1 = int(tile_res * 0.25), int(tile_res * 0.75)
    zone_mask = is_skin[cy0:cy1, cx0:cx1]
    if zone_mask.any():
        zone_rgb = tile_rgb[cy0:cy1, cx0:cx1]
        dist = np.linalg.norm(zone_rgb - skin_med[None, None, :], axis=2)
        dist = np.where(zone_mask, dist, 1e9)
        ry, rx = np.unravel_index(int(np.argmin(dist)), dist.shape)
        sy = int(np.clip(cy0 + ry, 2, tile_res - 3))
        sx = int(np.clip(cx0 + rx, 2, tile_res - 3))
    else:
        sy, sx = tile_res // 2, tile_res // 2
    tile_rgb[sy - 2 : sy + 3, sx - 2 : sx + 3] = skin_med
    skin_uv = ((sx + 0.5) / float(tile_res), (sy + 0.5) / float(tile_res))

    # Put clean front-face zoom tile in slot 1 (MUST clear & populate materials BEFORE assigning material_index=1!)
    front_img = save_and_pack_array(np.concatenate([tile_rgb, np.ones((tile_res, tile_res, 1), dtype=np.float32)], axis=2), "MascotFaceFront_1K", tmp_dir, "sRGB", "PNG")
    side_img = save_and_pack_array(out_px, "MascotFaceSide_2K", tmp_dir, "sRGB", "JPEG")

    face.data.materials.clear()
    face.data.materials.append(make_tex_mtoon("MascotFaceSideMat", side_img))
    face.data.materials.append(make_tex_mtoon("MascotFaceFrontMat", front_img))

    # Remap front_pis to [0..1, 0..1] and material_index = 1
    for pi in front_pis:
        p = face.data.polygons[pi]
        p.material_index = 1
        for li in p.loop_indices:
            uv = uv_layer[li].uv
            uv.x = max(0.0, min(1.0, (uv.x - u0) / (u1 - u0)))
            uv.y = max(0.0, min(1.0, (uv.y - v0) / (v1 - v0)))
    print(f"[restore] built dedicated 1K front-face UV zoom ({len(front_pis)} polys), heart UV=({hu_n:.3f},{hv_n:.3f}) dist={best_d*1000:.1f}mm skin_uv=({skin_uv[0]:.3f},{skin_uv[1]:.3f})")
    return front_img, skin_uv


def carve_eye_sockets_and_build_eyes(
    face: bpy.types.Object,
    base_px: np.ndarray,
    eye_spheres: dict[str, tuple[Vector, float]],
    tmp_dir: Path,
    s_ratio: float,
) -> tuple[bpy.types.Object, dict[str, Vector]]:
    """
    Carve ONLY the blurry sclera/iris interior triangles on Face (keeping 100% of dark 3D spiky
    upper eyelashes!), extrude a 2.5mm socket lip inward, and build dedicated 1024x1024 wet-cornea
    ruby-to-rose anime eyeballs seated flush at the exact LSQ-fitted centers.
    """
    # Build high-res 1024x1024 lossless ruby-to-pink anime eye texture matching ref (4).png!
    res = 1024
    yy, xx = np.mgrid[0:res, 0:res]
    u = xx / float(res)
    v = yy / float(res)
    du = (u - 0.5) / 0.345
    dv = (v - 0.522) / 0.385
    r = np.sqrt(du * du + dv * dv)
    ang = np.arctan2(dv, du)

    # Clean white sclera with soft warm upper-eyelid cast shadow
    sclera = np.ones((res, res, 3), dtype=np.float32) * np.array([0.97, 0.95, 0.96], dtype=np.float32)
    lid_sh = np.clip((v - 0.58) / 0.30, 0.0, 1.0) * 0.20
    sclera = sclera * (1.0 - lid_sh[:, :, None]) + np.array([0.74, 0.62, 0.68])[None, None, :] * lid_sh[:, :, None]

    # Concentric anime deep ruby-garnet -> crimson -> glowing rose-pink lower crescent (matching ref (4).png)
    tv = np.clip((dv + 1.0) * 0.5, 0.0, 1.0)
    c_top = np.array([0.30, 0.02, 0.09], dtype=np.float32)
    c_mid = np.array([0.74, 0.05, 0.21], dtype=np.float32)
    c_bot = np.array([0.98, 0.36, 0.56], dtype=np.float32)
    iris = np.where(
        tv[:, :, None] > 0.45,
        c_mid + (c_top - c_mid) * ((tv[:, :, None] - 0.45) / 0.55),
        c_bot + (c_mid - c_bot) * (tv[:, :, None] / 0.45),
    )
    # Fine radial iris fibers
    rays = (np.sin(ang * 28.0) * 0.5 + 0.5) * 0.09 * np.exp(-((r - 0.58) / 0.25) ** 2)
    iris = np.clip(iris + rays[:, :, None] * np.array([0.9, 0.4, 0.5]), 0.0, 1.0)
    # Lower glowing pink crescent
    cresc = np.exp(-(((dv + 0.46) / 0.24) ** 2 + (du / 0.60) ** 2) * 1.9)
    iris = iris * (1.0 - cresc[:, :, None] * 0.58) + np.array([1.0, 0.72, 0.85])[None, None, :] * (cresc[:, :, None] * 0.58)
    # Upper dark shadow + crisp outer limbal ring
    ush = np.clip((dv - 0.25) / 0.55, 0.0, 1.0) * 0.46
    iris = iris * (1.0 - ush[:, :, None]) + np.array([0.14, 0.01, 0.06])[None, None, :] * ush[:, :, None]
    limbal = np.clip((r - 0.76) / 0.18, 0.0, 1.0)
    iris = iris * (1.0 - limbal[:, :, None] * 0.82) + np.array([0.16, 0.02, 0.07])[None, None, :] * (limbal[:, :, None] * 0.82)
    # Dark-ruby vertical-oval pupil
    rp = np.sqrt((du / 0.28) ** 2 + ((dv - 0.02) / 0.35) ** 2)
    pupil = np.clip((1.05 - rp) / 0.22, 0.0, 1.0)
    iris = iris * (1.0 - pupil[:, :, None]) + np.array([0.09, 0.01, 0.03])[None, None, :] * pupil[:, :, None]

    iris_mask = np.clip((1.02 - r) / 0.06, 0.0, 1.0)
    eye_rgb = sclera * (1.0 - iris_mask[:, :, None]) + iris * iris_mask[:, :, None]

    # Razor-sharp studio catchlights (upper-left softbox oval + tiny lower-right jewel dot)
    hl1 = np.clip((1.0 - np.sqrt(((du + 0.42) / 0.20) ** 2 + ((dv - 0.42) / 0.17) ** 2)) / 0.20, 0.0, 1.0)
    hl2 = np.clip((1.0 - np.sqrt(((du - 0.28) / 0.10) ** 2 + ((dv + 0.30) / 0.09) ** 2)) / 0.22, 0.0, 1.0) * 0.90
    hl = np.clip(hl1 + hl2, 0.0, 1.0)
    eye_rgb = eye_rgb * (1.0 - hl[:, :, None]) + np.ones(3, dtype=np.float32)[None, None, :] * hl[:, :, None]
    eye_img = save_and_pack_array(np.concatenate([eye_rgb, np.ones((res, res, 1), dtype=np.float32)], axis=2), "MascotEyeIris_1K", tmp_dir, "sRGB")
    eye_mat = make_tex_mtoon("MascotEyeMat", eye_img, shade_rgb=(0.95, 0.92, 0.95), toony=0.95, shift=0.0)

    # Carve Face socket interior (strictly sclera + red iris faces inside eye aperture; keep dark lashes!)
    # Use the original 2K FaceSide pixels for accurate mask before mat 1 remap
    orig_img = bpy.data.images.get("MascotFaceSide_2K")
    ow, oh = orig_img.size
    opx = np.array(orig_img.pixels[:], dtype=np.float32).reshape((oh, ow, 4))
    bm = bmesh.new()
    bm.from_mesh(face.data)
    uv_layer = bm.loops.layers.uv.active
    del_faces = []
    # Note: FaceFront mat=1 uses 0..1 cropped tile — check color directly against either image!
    front_img = bpy.data.images.get("MascotFaceFront_1K")
    fw, fh = front_img.size
    fpx = np.array(front_img.pixels[:], dtype=np.float32).reshape((fh, fw, 4))
    for f in bm.faces:
        c = f.calc_center_median()
        if c.y > -0.065 * s_ratio or not (1.3515 * s_ratio < c.z < 1.3775 * s_ratio):
            continue
        if not (0.025 * s_ratio < abs(c.x) < 0.061 * s_ratio):
            continue
        # Sample face center RGB
        u = sum(lp[uv_layer].uv.x for lp in f.loops) / len(f.loops)
        v = sum(lp[uv_layer].uv.y for lp in f.loops) / len(f.loops)
        if f.material_index == 1:
            r, g, b = fpx[min(max(int(v * fh), 0), fh - 1), min(max(int(u * fw), 0), fw - 1), :3]
        else:
            r, g, b = opx[min(max(int(v * oh), 0), oh - 1), min(max(int(u * ow), 0), ow - 1), :3]
        is_sclera = min(r, g, b) > 0.60 and (r - b) < 0.17
        is_iris = r > 0.36 and (r - g) > 0.14 and b < 0.58
        if is_sclera or is_iris:
            del_faces.append(f)

    if del_faces:
        bmesh.ops.delete(bm, geom=del_faces, context="FACES")
        rim_edges = [
            e
            for e in bm.edges
            if e.is_boundary
            and e.verts[0].co.y < -0.062 * s_ratio
            and 1.348 * s_ratio < e.verts[0].co.z < 1.381 * s_ratio
            and 0.022 * s_ratio < abs(e.verts[0].co.x) < 0.064 * s_ratio
        ]
        # Tangentially smooth lower/side eye-rim vertices (keep dark upper lash ridge intact!)
        rim_vert_set = {v for e in rim_edges for v in e.verts}
        rim_adj: dict[bmesh.types.BMVert, list[bmesh.types.BMVert]] = {v: [] for v in rim_vert_set}
        for e in rim_edges:
            a, b = e.verts[0], e.verts[1]
            rim_adj[a].append(b)
            rim_adj[b].append(a)
        smooth_pos = {}
        for v, nbrs in rim_adj.items():
            if len(nbrs) == 2 and v.co.z < 1.371 * s_ratio:
                avg = (nbrs[0].co + nbrs[1].co) * 0.5
                smooth_pos[v] = v.co * 0.45 + avg * 0.55
        for v, nco in smooth_pos.items():
            v.co = nco
        # Extrude inward socket collar radially toward fitted eyeball sphere center for zero 3/4 gap
        if rim_edges:
            ext = bmesh.ops.extrude_edge_only(bm, edges=rim_edges)
            ext_vs = [g for g in ext["geom"] if isinstance(g, bmesh.types.BMVert)]
            for v in ext_vs:
                ctr = eye_spheres["L" if v.co.x > 0 else "R"][0]
                v.co = ctr + (v.co - ctr) * 0.86
    bm.to_mesh(face.data)
    bm.free()
    face.data.update()
    print(f"[restore] carved {len(del_faces)} blurry eye dome faces (kept 100% 3D spiky eyelashes!)")

    # Build left & right high-res front-facing curved eyeballs seated flush behind socket rim
    eye_objs = []
    eye_pivots: dict[str, Vector] = {}
    for side, sx in (("L", 1.0), ("R", -1.0)):
        ctr, rad = eye_spheres[side]
        # Shift center slightly forward/outward so iris fills aperture cleanly dead-center
        fit_c = Vector((ctr.x * 1.045, ctr.y - 0.0010 * s_ratio, ctr.z))
        eye_pivots[side] = fit_c
        fit_r = max(0.0178 * s_ratio, min(0.0225 * s_ratio, rad * 1.05))

        bm = bmesh.new()
        uv_l = bm.loops.layers.uv.new("UVMap")
        rings_n, segs_n = 24, 32
        grid = []
        for ri in range(rings_n + 1):
            # Front hemisphere cap facing -Y (theta=0 at front pole -Y)
            theta = (ri / float(rings_n)) * (math.pi * 0.46)
            row = []
            for si in range(segs_n):
                phi = 2.0 * math.pi * si / float(segs_n)
                lx = math.sin(theta) * math.cos(phi)
                lz = math.sin(theta) * math.sin(phi)
                ly = -math.cos(theta)
                # Slight concave parallax recess inside iris (< 0.45 rad) for genuine 3D anime depth!
                r_use = fit_r * (1.0 - 0.025 * max(0.0, 1.0 - theta / 0.42))
                row.append(bm.verts.new(fit_c + Vector((lx * r_use, ly * r_use, lz * r_use))))
            grid.append(row)
        for ri in range(rings_n):
            for si in range(segs_n):
                sn = (si + 1) % segs_n
                f = bm.faces.new((grid[ri][si], grid[ri + 1][si], grid[ri + 1][sn], grid[ri][sn]))
                f.smooth = True
                for lp in f.loops:
                    dvec = (lp.vert.co - fit_c).normalized()
                    lp[uv_l].uv = (0.5 + dvec.x * 0.56, 0.5 + dvec.z * 0.56)
        emesh = bpy.data.meshes.new(f"Eye{side}Mesh")
        bm.to_mesh(emesh)
        bm.free()
        eobj = bpy.data.objects.new(f"Eye{side}", emesh)
        eobj.data.materials.append(eye_mat)
        bpy.context.scene.collection.objects.link(eobj)
        vg = eobj.vertex_groups.new(name="left_eye" if side == "L" else "right_eye")
        vg.add(list(range(len(eobj.data.vertices))), 1.0, "REPLACE")
        eye_objs.append(eobj)

    bpy.ops.object.select_all(action="DESELECT")
    for o in eye_objs:
        o.select_set(True)
    bpy.context.view_layer.objects.active = eye_objs[0]
    bpy.ops.object.join()
    eyes = bpy.context.view_layer.objects.active
    eyes.name = "Eyes"
    eyes.data.name = "EyesMesh"
    return eyes, eye_pivots


def build_crisp_earrings(s_ratio: float) -> bpy.types.Object:
    """Build hard-surface silver hoops + links + extruded black bat-wing charms + red upper studs."""
    mat_silver = make_solid_mtoon("MascotSilverMat", "#D8E0EA")
    mat_bat = make_solid_mtoon("MascotBatMat", "#1C1724")
    mat_red = make_solid_mtoon("MascotRedStudMat", "#D41932")

    def extruded_poly(name: str, pts_xz, center: Vector, thick: float, mat: bpy.types.Material, rot_z: float = 0.0):
        bm = bmesh.new()
        rot = Euler((0.0, 0.0, rot_z), "XYZ").to_matrix()
        front = [bm.verts.new(center + rot @ Vector((x, -thick * 0.5, z))) for x, z in pts_xz]
        back = [bm.verts.new(center + rot @ Vector((x, thick * 0.5, z))) for x, z in pts_xz]
        bm.faces.new(front)
        bm.faces.new(list(reversed(back)))
        n = len(pts_xz)
        for i in range(n):
            j = (i + 1) % n
            bm.faces.new((front[i], back[i], back[j], front[j]))
        mesh = bpy.data.meshes.new(name + "Mesh")
        bm.to_mesh(mesh)
        bm.free()
        obj = bpy.data.objects.new(name, mesh)
        obj.data.materials.append(mat)
        bpy.context.scene.collection.objects.link(obj)
        return obj

    parts = []
    bs = 0.0138 * s_ratio
    bat_pts = [
        (0.0, 0.35 * bs), (0.18 * bs, 0.56 * bs), (0.24 * bs, 0.25 * bs), (0.95 * bs, 0.65 * bs),
        (1.08 * bs, 0.14 * bs), (0.72 * bs, -0.06 * bs), (0.62 * bs, -0.45 * bs), (0.32 * bs, -0.22 * bs),
        (0.0, -0.58 * bs), (-0.32 * bs, -0.22 * bs), (-0.62 * bs, -0.45 * bs), (-0.72 * bs, -0.06 * bs),
        (-1.08 * bs, 0.14 * bs), (-0.95 * bs, 0.65 * bs), (-0.24 * bs, 0.25 * bs), (-0.18 * bs, 0.56 * bs),
    ]
    for sx, side, x_ear in ((1.0, "L", 0.104), (-1.0, "R", -0.095)):
        bpy.ops.mesh.primitive_torus_add(
            major_radius=0.0056 * s_ratio, minor_radius=0.0010 * s_ratio,
            location=(x_ear * s_ratio, -0.014 * s_ratio, 1.343 * s_ratio),
            rotation=(0.0, math.pi * 0.5, 0.0),
        )
        hoop = bpy.context.active_object
        hoop.data.materials.append(mat_silver)
        parts.append(hoop)
        # Small silver piercing cap covering earlobe notch at top of hoop
        bpy.ops.mesh.primitive_uv_sphere_add(
            segments=12, ring_count=8, radius=0.0024 * s_ratio,
            location=(x_ear * s_ratio, -0.014 * s_ratio, 1.348 * s_ratio),
        )
        cap = bpy.context.active_object
        cap.data.materials.append(mat_silver)
        parts.append(cap)
        bpy.ops.mesh.primitive_cylinder_add(
            vertices=8, radius=0.0010 * s_ratio, depth=0.011 * s_ratio,
            location=(x_ear * s_ratio, -0.014 * s_ratio, 1.334 * s_ratio),
        )
        link = bpy.context.active_object
        link.data.materials.append(mat_silver)
        parts.append(link)
        parts.append(extruded_poly(f"BatCharm{side}", bat_pts, Vector((x_ear * s_ratio, -0.014 * s_ratio, 1.324 * s_ratio)), 0.0028 * s_ratio, mat_bat, rot_z=sx * 0.22))
        # Tiny glossy crimson upper-ear stud matching ref (4)/(6).png
        bpy.ops.mesh.primitive_uv_sphere_add(segments=12, ring_count=8, radius=0.0028 * s_ratio, location=((x_ear + sx * 0.006) * s_ratio, -0.010 * s_ratio, 1.353 * s_ratio))
        stud = bpy.context.active_object
        stud.data.materials.append(mat_red)
        parts.append(stud)

    bpy.ops.object.select_all(action="DESELECT")
    for p in parts:
        p.select_set(True)
    bpy.context.view_layer.objects.active = parts[0]
    bpy.ops.object.join()
    earrings = bpy.context.view_layer.objects.active
    earrings.name = "Earrings"
    bpy.ops.object.shade_smooth()
    return earrings


def build_armature_apose(scale: float, eye_pivots: dict[str, Vector]) -> tuple[bpy.types.Object, float]:
    def p(x: float, y: float, z: float) -> Vector:
        return Vector((x * scale, y * scale, z * scale))

    s_ratio = scale / 1.30
    ua_l, ha_l = p(0.105, 0.008, 0.843), p(0.280, 0.003, 0.631)
    slope_rad = math.atan2(-(ha_l - ua_l).z, (ha_l - ua_l).x)

    arm_data = bpy.data.armatures.new("Armature")
    arm_obj = bpy.data.objects.new("Armature", arm_data)
    bpy.context.scene.collection.objects.link(arm_obj)
    bpy.context.view_layer.objects.active = arm_obj
    bpy.ops.object.mode_set(mode="EDIT")
    eb = arm_data.edit_bones

    def add_bone(name: str, head: Vector, tail: Vector, parent_name: str | None = None, connect: bool = False):
        b = eb.new(name)
        b.head = head
        b.tail = tail
        if parent_name:
            b.parent = eb[parent_name]
            b.use_connect = connect
        return b

    add_bone("hips", p(0.0, 0.005, 0.580), p(0.0, 0.004, 0.660))
    add_bone("spine", p(0.0, 0.004, 0.660), p(0.0, 0.004, 0.745), "hips", True)
    add_bone("chest", p(0.0, 0.004, 0.745), p(0.0, 0.005, 0.815), "spine", True)
    add_bone("upper_chest", p(0.0, 0.005, 0.815), p(0.0, 0.008, 0.915), "chest", True)
    add_bone("neck", p(0.0, 0.008, 0.915), p(0.0, 0.006, 0.975), "upper_chest", True)
    add_bone("head", p(0.0, 0.006, 0.975), p(0.0, 0.006, 1.135), "neck", True)

    add_bone("left_eye", eye_pivots["L"], eye_pivots["L"] + Vector((0.0, -0.025 * s_ratio, 0.0)), "head")
    add_bone("right_eye", eye_pivots["R"], eye_pivots["R"] + Vector((0.0, -0.025 * s_ratio, 0.0)), "head")

    for side, sx in (("left", 1.0), ("right", -1.0)):
        sh_h, ua_h, la_h, ha_h, ha_t = p(0.035 * sx, 0.006, 0.845), p(0.105 * sx, 0.008, 0.843), p(0.205 * sx, 0.009, 0.723), p(0.280 * sx, 0.003, 0.631), p(0.314 * sx, -0.004, 0.592)
        add_bone(f"{side}_shoulder", sh_h, ua_h, "upper_chest")
        add_bone(f"{side}_upper_arm", ua_h, la_h, f"{side}_shoulder", True)
        add_bone(f"{side}_lower_arm", la_h, ha_h, f"{side}_upper_arm", True)
        add_bone(f"{side}_hand", ha_h, ha_t, f"{side}_lower_arm", True)
        dir_s = (ha_t - ha_h).normalized()
        front_s = Vector((0.0, -1.0, 0.0))
        for fname, segs, fwd_off, y_off, l1, l2, l3, splay in (
            ("thumb", ("metacarpal", "proximal", "distal"), 0.008, -0.011, 0.010, 0.010, 0.010, 0.45),
            ("index", ("proximal", "intermediate", "distal"), 0.028, -0.010, 0.012, 0.010, 0.009, 0.08),
            ("middle", ("proximal", "intermediate", "distal"), 0.030, -0.002, 0.013, 0.011, 0.009, 0.0),
            ("ring", ("proximal", "intermediate", "distal"), 0.028, 0.005, 0.012, 0.010, 0.008, -0.06),
            ("little", ("proximal", "intermediate", "distal"), 0.025, 0.011, 0.010, 0.008, 0.007, -0.14),
        ):
            f_dir = (dir_s + front_s * splay).normalized()
            p0 = ha_h + dir_s * (fwd_off * scale) + front_s * (-y_off * scale)
            p1, p2, p3 = p0 + f_dir * (l1 * scale), p0 + f_dir * ((l1 + l2) * scale), p0 + f_dir * ((l1 + l2 + l3) * scale)
            add_bone(f"{side}_{fname}_{segs[0]}", p0, p1, f"{side}_hand")
            add_bone(f"{side}_{fname}_{segs[1]}", p1, p2, f"{side}_{fname}_{segs[0]}", True)
            add_bone(f"{side}_{fname}_{segs[2]}", p2, p3, f"{side}_{fname}_{segs[1]}", True)

    for side, sx in (("left", 1.0), ("right", -1.0)):
        add_bone(f"{side}_upper_leg", p(0.058 * sx, 0.005, 0.560), p(0.050 * sx, 0.015, 0.300), "hips")
        add_bone(f"{side}_lower_leg", p(0.050 * sx, 0.015, 0.300), p(0.045 * sx, 0.008, 0.065), f"{side}_upper_leg", True)
        add_bone(f"{side}_foot", p(0.045 * sx, 0.008, 0.065), p(0.045 * sx, -0.075, 0.018), f"{side}_lower_leg", True)

    def sv(x: float, y: float, z: float) -> Vector:
        return Vector((x * s_ratio, y * s_ratio, z * s_ratio))

    add_bone("ahoge_1", sv(0.000, -0.010, 1.485), sv(0.015, -0.012, 1.520), "head")
    add_bone("ahoge_2", sv(0.015, -0.012, 1.520), sv(0.036, -0.012, 1.545), "ahoge_1", True)
    add_bone("hair_L_1", sv(0.095, -0.010, 1.335), sv(0.118, -0.010, 1.292), "head")
    add_bone("hair_L_2", sv(0.118, -0.010, 1.292), sv(0.132, -0.008, 1.260), "hair_L_1", True)
    add_bone("hair_R_1", sv(-0.095, -0.010, 1.335), sv(-0.118, -0.010, 1.292), "head")
    add_bone("hair_R_2", sv(-0.118, -0.010, 1.292), sv(-0.132, -0.008, 1.260), "hair_R_1", True)
    add_bone("hair_B_1", sv(0.000, 0.095, 1.330), sv(0.000, 0.116, 1.290), "head")
    add_bone("hair_B_2", sv(0.000, 0.116, 1.290), sv(0.000, 0.125, 1.260), "hair_B_1", True)
    add_bone("earring_L_1", sv(0.104, -0.014, 1.339), sv(0.104, -0.014, 1.326), "head")
    add_bone("earring_L_2", sv(0.104, -0.014, 1.326), sv(0.104, -0.014, 1.312), "earring_L_1", True)
    add_bone("earring_R_1", sv(-0.095, -0.014, 1.339), sv(-0.095, -0.014, 1.326), "head")
    add_bone("earring_R_2", sv(-0.095, -0.014, 1.326), sv(-0.095, -0.014, 1.312), "earring_R_1", True)

    for sname, s0, s1, s2 in (
        ("skirt_F", p(0.0, -0.140, 0.480), p(0.0, -0.175, 0.355), p(0.0, -0.205, 0.230)),
        ("skirt_B", p(0.0, 0.145, 0.480), p(0.0, 0.180, 0.355), p(0.0, 0.215, 0.230)),
        ("skirt_L", p(0.140, 0.0, 0.480), p(0.175, 0.0, 0.355), p(0.215, 0.0, 0.230)),
        ("skirt_R", p(-0.140, 0.0, 0.480), p(-0.175, 0.0, 0.355), p(-0.215, 0.0, 0.230)),
    ):
        add_bone(f"{sname}_1", s0, s1, "hips")
        add_bone(f"{sname}_2", s1, s2, f"{sname}_1", True)

    bpy.ops.object.mode_set(mode="OBJECT")
    return arm_obj, slope_rad


def pt_seg_dist(pt: Vector, a: Vector, b: Vector) -> float:
    ab = b - a
    lsq = ab.length_squared
    if lsq < 1e-10:
        return (pt - a).length
    t = max(0.0, min(1.0, (pt - a).dot(ab) / lsq))
    return (pt - (a + ab * t)).length


def assign_body_weights_and_bake_tpose(body: bpy.types.Object, arm_obj: bpy.types.Object, slope_rad: float, scale: float) -> None:
    mesh = body.data
    n_verts = len(mesh.vertices)
    bone_segs = {b.name: (b.head_local.copy(), b.tail_local.copy()) for b in arm_obj.data.bones}
    arm_l_a, arm_l_b = bone_segs["left_upper_arm"][0], bone_segs["left_hand"][1]
    arm_r_a, arm_r_b = bone_segs["right_upper_arm"][0], bone_segs["right_hand"][1]
    finger_names = ("thumb", "index", "middle", "ring", "little")
    arm_sets = {
        side: [b.name for b in arm_obj.data.bones if b.name.startswith(f"{side}_") and not any(k in b.name for k in ("upper_leg", "lower_leg", "foot", "eye"))]
        for side in ("left", "right")
    }
    vg_map = {b.name: body.vertex_groups.new(name=b.name) for b in arm_obj.data.bones}

    def gauss(d: float, r: float) -> float:
        return math.exp(-((d / max(r, 1e-4)) ** 2) * 2.4)

    vert_region = ["torso"] * n_verts
    vert_w: list[dict[str, float]] = [{} for _ in range(n_verts)]
    s_ratio = scale / 1.30
    z_foot_max = 0.345 * scale
    z_skirt_top = 0.625 * scale

    for vi, v in enumerate(mesh.vertices):
        co = v.co
        w: dict[str, float] = {}
        z_s = co.z / s_ratio
        x_abs = abs(co.x) / s_ratio
        d_arm = pt_seg_dist(co, arm_l_a, arm_l_b) if co.x >= 0 else pt_seg_dist(co, arm_r_a, arm_r_b)
        in_arm = (x_abs > (0.19 + (0.92 - z_s) * 0.65)) if (0.74 <= z_s < 0.95) else (x_abs > 0.136 and d_arm < 0.115 * scale if 0.95 <= z_s < 1.17 else False)
        if in_arm:
            side = "left" if co.x > 0 else "right"
            vert_region[vi] = f"arm_{side}"
            in_hand = (co - bone_segs[f"{side}_hand"][0]).length < 0.055 * scale and abs(co.x) > 0.255 * scale
            for bname in arm_sets[side]:
                is_f = any(k in bname for k in finger_names)
                if (is_f and not in_hand) or (bname.endswith("_shoulder") and abs(co.x) > 0.155 * scale):
                    continue
                val = gauss(pt_seg_dist(co, *bone_segs[bname]), 0.018 * scale if is_f else 0.068 * scale) * (1.65 if is_f else 1.0)
                if val > 1e-4:
                    w[bname] = val
            if abs(co.x) < 0.132 * scale and co.z > 0.785 * scale:
                t = max(0.0, (0.132 * scale - abs(co.x)) / (0.027 * scale))
                w[f"{side}_shoulder"] = w.get(f"{side}_shoulder", 0.0) + t * 1.4
                w["upper_chest"] = t * 0.65
        elif co.z < z_foot_max:
            side = "left" if co.x >= 0 else "right"
            vert_region[vi] = f"leg_{side}"
            for bname in (f"{side}_upper_leg", f"{side}_lower_leg", f"{side}_foot"):
                w[bname] = gauss(pt_seg_dist(co, *bone_segs[bname]), 0.078 * scale)
            if co.z > 0.215 * scale and math.hypot(co.x, co.y) > 0.115 * scale:
                for sn in ("skirt_F", "skirt_B", "skirt_L", "skirt_R"):
                    d = pt_seg_dist(co, *bone_segs[f"{sn}_2"])
                    if d < 0.14 * scale:
                        w[f"{sn}_2"] = gauss(d, 0.12 * scale) * 1.5
                        w["hips"] = max(w.get("hips", 0.0), 0.25)
        elif co.z <= z_skirt_top:
            vert_region[vi] = "skirt"
            w["hips"] = 0.65
            tw = max(0.0, (co.z - 0.52 * scale) / (0.105 * scale))
            if tw > 0.05:
                w["spine"] = tw * 0.55
            hem = max(0.0, min(1.0, (0.52 * scale - co.z) / (0.28 * scale)))
            if hem > 0.05 and math.hypot(co.x, co.y) > 0.095 * scale:
                for sn in ("skirt_F", "skirt_B", "skirt_L", "skirt_R"):
                    w[f"{sn}_1"] = gauss(pt_seg_dist(co, *bone_segs[f"{sn}_1"]), 0.17 * scale) * hem * 0.45
                    w[f"{sn}_2"] = gauss(pt_seg_dist(co, *bone_segs[f"{sn}_2"]), 0.17 * scale) * hem * 0.55
            else:
                w[f"{'left' if co.x >= 0 else 'right'}_upper_leg"] = 0.35 * hem
        else:
            vert_region[vi] = "torso"
            for bname in ("hips", "spine", "chest", "upper_chest", "neck"):
                w[bname] = gauss(pt_seg_dist(co, *bone_segs[bname]), 0.095 * scale)
            if co.z > 0.78 * scale and abs(co.x) > 0.065 * scale:
                side = "left" if co.x > 0 else "right"
                w[f"{side}_shoulder"] = gauss(pt_seg_dist(co, *bone_segs[f"{side}_shoulder"]), 0.075 * scale) * 0.55
            if co.z > 0.945 * scale:
                w["neck"] = max(w.get("neck", 0.0), 1.6)
        vert_w[vi] = w or {"hips": 1.0}

    adj = [[] for _ in range(n_verts)]
    for e in mesh.edges:
        u, v = e.vertices[0], e.vertices[1]
        if vert_region[u] == vert_region[v]:
            adj[u].append(v)
            adj[v].append(u)

    def top4(d: dict[str, float]) -> dict[str, float]:
        items = sorted(d.items(), key=lambda kv: kv[1], reverse=True)[:4]
        s = sum(v for _, v in items)
        return {k: v / s for k, v in items} if s > 1e-8 else {"hips": 1.0}

    vert_w = [top4(d) for d in vert_w]
    for _ in range(4):
        nxt = []
        for vi in range(n_verts):
            nbrs = adj[vi]
            if not nbrs:
                nxt.append(vert_w[vi])
                continue
            acc = {k: val * 0.52 for k, val in vert_w[vi].items()}
            inv = 0.48 / len(nbrs)
            for nb in nbrs:
                for k, val in vert_w[nb].items():
                    acc[k] = acc.get(k, 0.0) + val * inv
            nxt.append(top4(acc))
        vert_w = nxt
    for vi, wd in enumerate(vert_w):
        for bname, val in wd.items():
            if val > 0.002:
                vg_map[bname].add([vi], val, "REPLACE")

    # Bake A-Pose -> standard horizontal VRM 1.0 T-Pose
    mod = body.modifiers.new(name="Armature", type="ARMATURE")
    mod.object = arm_obj
    body.parent = arm_obj
    bpy.ops.object.select_all(action="DESELECT")
    arm_obj.select_set(True)
    bpy.context.view_layer.objects.active = arm_obj
    bpy.ops.object.mode_set(mode="POSE")
    for side, sign in (("left", -1.0), ("right", 1.0)):
        pb = arm_obj.pose.bones[f"{side}_upper_arm"]
        pb.rotation_mode = "QUATERNION"
        wr = Euler((0.0, sign * slope_rad, 0.0), "XYZ").to_matrix().to_4x4()
        pb.rotation_quaternion = (pb.bone.matrix_local.inverted() @ wr @ pb.bone.matrix_local).to_quaternion()
    bpy.context.view_layer.update()
    bpy.ops.object.mode_set(mode="OBJECT")

    bpy.ops.object.select_all(action="DESELECT")
    body.select_set(True)
    bpy.context.view_layer.objects.active = body
    bpy.ops.object.modifier_apply(modifier=mod.name)

    bpy.ops.object.select_all(action="DESELECT")
    arm_obj.select_set(True)
    bpy.context.view_layer.objects.active = arm_obj
    bpy.ops.object.mode_set(mode="POSE")
    bpy.ops.pose.armature_apply(selected=False)
    bpy.ops.object.mode_set(mode="OBJECT")
    body.modifiers.new(name="Armature", type="ARMATURE").object = arm_obj


def add_socket_eyelids_and_oral_pocket_shapekeys(
    face: bpy.types.Object,
    eye_pivots: dict[str, Vector],
    eye_spheres: dict[str, tuple[Vector, float]],
    mouth_3d: Vector,
    skin_uv: tuple[float, float],
    s_ratio: float,
) -> list[str]:
    """
    Build TRUE socket-conforming curved 3D eyelids (zero bang clipping, zero flat sticker!)
    and a recessed 3D oral pocket (dark crimson cavity + ivory upper teeth + cute devil fangs +
    coral tongue) tucked invisibly behind the closed Basis smile, revealed cleanly when lips part.
    """
    mat_lash = make_solid_mtoon("MascotLidLashMat", "#240E18", unlit=True)
    mat_mouth = make_solid_mtoon("MascotMouthCavityMat", "#5E1224", unlit=True)
    mat_tongue = make_solid_mtoon("MascotTongueMat", "#EB6E8A", unlit=True)
    mat_teeth = make_solid_mtoon("MascotTeethMat", "#FBF5F2", unlit=True)

    for m in (mat_lash, mat_mouth, mat_tongue, mat_teeth):
        face.data.materials.append(m)
    mi_lash, mi_mouth, mi_tongue, mi_teeth = range(len(face.data.materials) - 4, len(face.data.materials))

    bm = bmesh.new()
    bm.from_mesh(face.data)
    uv_l = bm.loops.layers.uv.active
    orig_vcount = len(bm.verts)

    # 1. Socket-conforming curved 3D upper eyelids (hidden ABOVE upper socket rim in Basis!)
    lid_groups: dict[str, list[int]] = {}
    for side in ("L", "R"):
        ctr = eye_pivots[side]
        # Must sit cleanly OUTSIDE the eyeball sphere (+2.0mm) yet well behind front hair bangs!
        rad = max(0.0178 * s_ratio, min(0.0225 * s_ratio, eye_spheres[side][1] * 1.05)) + 0.0020 * s_ratio
        cols, rows = 16, 11
        grid = []
        # Basis: tucked cleanly between tz = +0.56..+1.58 rad (covers 100% socket height after +64 deg sweep!)
        for ri in range(rows):
            tz = 0.56 + (ri / float(rows - 1)) * 1.02  # row 0 = curved dark lash edge, rows 1..10 = skin
            row = []
            for ci in range(cols):
                tx = -0.94 + (ci / float(cols - 1)) * 1.88
                px = math.sin(tx) * math.cos(tz) * rad
                pz = math.sin(tz) * rad
                py = -math.cos(tx) * math.cos(tz) * rad
                row.append(bm.verts.new(ctr + Vector((px, py, pz))))
            grid.append(row)
        for ri in range(rows - 1):
            for ci in range(cols - 1):
                f = bm.faces.new((grid[ri][ci], grid[ri][ci + 1], grid[ri + 1][ci + 1], grid[ri + 1][ci]))
                # Reuse MascotFaceFrontMat (slot 1) sampled at pure cheek skin_uv for seamless MToon blink/wink
                f.material_index = mi_lash if ri == 0 else 1
                f.smooth = True
                if ri >= 1 and uv_l is not None:
                    for lp in f.loops:
                        lp[uv_l].uv = skin_uv
        bm.verts.index_update()
        lid_groups[side] = [v.index for row in grid for v in row]

    # 2. Recessed 3D oral pocket (dark cavity, coral tongue, ivory teeth + 2 cute devil fangs!)
    mx, my, mz = mouth_3d.x, mouth_3d.y + 0.0052 * s_ratio, mouth_3d.z
    def add_oval(cx, cy, cz, rx, rz, mat_i, segs=16):
        cv = bm.verts.new(Vector((cx, cy, cz)))
        ring = [bm.verts.new(Vector((cx + math.cos(2 * math.pi * i / segs) * rx, cy, cz + math.sin(2 * math.pi * i / segs) * rz))) for i in range(segs)]
        for i in range(segs):
            f = bm.faces.new((cv, ring[(i + 1) % segs], ring[i]))
            f.material_index = mat_i
            f.smooth = True
        bm.verts.index_update()
        return [cv.index] + [v.index for v in ring]

    mouth_vs = add_oval(mx, my, mz, 0.0115 * s_ratio, 0.0078 * s_ratio, mi_mouth, 18)
    tongue_vs = add_oval(mx, my - 0.0005 * s_ratio, mz - 0.0030 * s_ratio, 0.0078 * s_ratio, 0.0040 * s_ratio, mi_tongue, 14)
    # Cute upper teeth + twin tiny pointed devil fangs
    fang_vs = []
    for fx in (-0.0055, 0.0055):
        v0 = bm.verts.new(Vector((mx + (fx - 0.0018) * s_ratio, my - 0.0008 * s_ratio, mz + 0.0050 * s_ratio)))
        v1 = bm.verts.new(Vector((mx + (fx + 0.0018) * s_ratio, my - 0.0008 * s_ratio, mz + 0.0050 * s_ratio)))
        v2 = bm.verts.new(Vector((mx + fx * s_ratio, my - 0.0009 * s_ratio, mz + 0.0012 * s_ratio)))
        f = bm.faces.new((v0, v1, v2))
        f.material_index = mi_teeth
        bm.verts.index_update()
        fang_vs.extend([v0.index, v1.index, v2.index])

    bm.to_mesh(face.data)
    bm.free()
    face.data.update()

    # Bind ALL Face vertices (original + eyelids + oral pocket) cleanly to `head`
    head_vg = face.vertex_groups.get("head") or face.vertex_groups.new(name="head")
    head_vg.add(list(range(len(face.data.vertices))), 1.0, "REPLACE")

    # Author Shape Keys
    face.shape_key_add(name="Basis", from_mix=False)
    basis_co = [v.co.copy() for v in face.data.vertices]

    def rotate_lid_key(sk, side: str, sweep_deg: float):
        ctr = eye_pivots[side]
        rmat = Euler((math.radians(sweep_deg), 0.0, 0.0), "XYZ").to_matrix()
        for vi in lid_groups[side]:
            rel = basis_co[vi] - ctr
            # Right-hand rule around +X: POSITIVE sweep rotates -Y front downward toward -Z!
            sk.data[vi].co = ctr + (rmat @ rel)

    for name, do_l, do_r, ang in (
        ("blink", True, True, 64.0),
        ("blink_left", True, False, 64.0),
        ("blink_right", False, True, 64.0),
        ("relaxed", True, True, 30.0),
        ("happy", True, True, 24.0),
    ):
        sk = face.shape_key_add(name=name, from_mix=False)
        if do_l:
            rotate_lid_key(sk, "L", ang)
        if do_r:
            rotate_lid_key(sk, "R", ang)

    def make_mouth_key(name: str, sx: float, sz: float, jaw_drop: float):
        sk = face.shape_key_add(name=name, from_mix=False)
        # Bring recessed oral pocket cleanly forward flush to parted lips (-10.2mm toward -Y)
        for vi in mouth_vs + tongue_vs + fang_vs:
            p = basis_co[vi]
            layer_off = -0.0002 if vi in tongue_vs else (-0.0003 if vi in fang_vs else 0.0)
            sk.data[vi].co = Vector((
                mx + (p.x - mx) * sx,
                p.y - (0.0102 - layer_off) * s_ratio,
                mz + (p.z - mz) * sz,
            ))
        # Part lower lip/chin skin gently downward + lift upper lip center slightly
        for vi in range(orig_vcount):
            p = basis_co[vi]
            if p.y < -0.070 * s_ratio and abs(p.x - mx) < 0.026 * s_ratio:
                fx = max(0.0, 1.0 - ((p.x - mx) / (0.026 * s_ratio)) ** 2)
                if (mz - 0.032 * s_ratio) < p.z < (mz + 0.001 * s_ratio):
                    fz = math.sin(max(0.0, min(1.0, (p.z - (mz - 0.032 * s_ratio)) / (0.033 * s_ratio))) * math.pi)
                    sk.data[vi].co = Vector((p.x, p.y + 0.0012 * s_ratio * fx * fz, p.z - jaw_drop * fx * fz))
                elif (mz + 0.001 * s_ratio) <= p.z < (mz + 0.012 * s_ratio):
                    fz = 1.0 - (p.z - mz) / (0.012 * s_ratio)
                    sk.data[vi].co = Vector((p.x, p.y, p.z + jaw_drop * 0.25 * fx * fz))

    make_mouth_key("aa", 0.90, 1.15, 0.0072 * s_ratio)
    make_mouth_key("oh", 0.58, 0.98, 0.0055 * s_ratio)
    make_mouth_key("ou", 0.44, 0.68, 0.0036 * s_ratio)
    make_mouth_key("ee", 1.15, 0.52, 0.0028 * s_ratio)
    make_mouth_key("ih", 0.95, 0.45, 0.0024 * s_ratio)
    make_mouth_key("surprised", 0.70, 1.18, 0.0072 * s_ratio)

    return [k.name for k in face.data.shape_keys.key_blocks if k.name != "Basis"]


def skin_head_objects(arm_obj: bpy.types.Object, horns: bpy.types.Object, hair: bpy.types.Object, face: bpy.types.Object, eyes: bpy.types.Object, earrings: bpy.types.Object, s_ratio: float) -> None:
    def attach(obj: bpy.types.Object):
        obj.parent = arm_obj
        obj.modifiers.new(name="Armature", type="ARMATURE").object = arm_obj

    # Horns rigid -> head
    hn_vg = horns.vertex_groups.new(name="head")
    hn_vg.add(list(range(len(horns.data.vertices))), 1.0, "REPLACE")
    attach(horns)

    # Hair -> head + gentle SpringBones on ahoge & lower bob tips
    bone_segs = {b.name: (b.head_local.copy(), b.tail_local.copy()) for b in arm_obj.data.bones}
    h_vgs = {n: hair.vertex_groups.new(name=n) for n in ("head", "ahoge_1", "ahoge_2", "hair_L_1", "hair_L_2", "hair_R_1", "hair_R_2", "hair_B_1", "hair_B_2")}
    for v in hair.data.vertices:
        co = v.co
        w = {"head": 1.0}
        if co.z > 1.48 * s_ratio:
            d1, d2 = pt_seg_dist(co, *bone_segs["ahoge_1"]), pt_seg_dist(co, *bone_segs["ahoge_2"])
            if min(d1, d2) < 0.055 * s_ratio:
                w = {"head": 0.25, "ahoge_1": math.exp(-((d1 / (0.04 * s_ratio)) ** 2)), "ahoge_2": math.exp(-((d2 / (0.04 * s_ratio)) ** 2)) * 1.4}
        elif co.z < 1.34 * s_ratio:
            t = max(0.0, min(1.0, (1.34 * s_ratio - co.z) / (0.08 * s_ratio))) * 0.65
            if abs(co.x) > 0.075 * s_ratio:
                sd = "L" if co.x > 0 else "R"
                w = {"head": 1.0 - t, f"hair_{sd}_1": t * 0.45, f"hair_{sd}_2": t * 0.55}
            elif co.y > 0.04 * s_ratio:
                w = {"head": 1.0 - t, "hair_B_1": t * 0.45, "hair_B_2": t * 0.55}
        s = sum(w.values())
        for bn, val in w.items():
            if val / s > 0.01:
                h_vgs[bn].add([v.index], val / s, "REPLACE")
    attach(hair)

    attach(face)
    attach(eyes)

    # Earrings -> studs/hoops rigid to head, bat charms to earring_L/R SpringBones
    e_vgs = {n: earrings.vertex_groups.new(name=n) for n in ("head", "earring_L_1", "earring_L_2", "earring_R_1", "earring_R_2")}
    for v in earrings.data.vertices:
        if v.co.z < 1.335 * s_ratio:
            sd = "L" if v.co.x > 0 else "R"
            t = max(0.0, min(1.0, (1.335 * s_ratio - v.co.z) / (0.022 * s_ratio)))
            e_vgs[f"earring_{sd}_1"].add([v.index], max(0.05, 1.0 - t), "REPLACE")
            e_vgs[f"earring_{sd}_2"].add([v.index], max(0.05, t), "REPLACE")
        else:
            e_vgs["head"].add([v.index], 1.0, "REPLACE")
    attach(earrings)


def configure_vrm1_extension(arm_obj: bpy.types.Object, face: bpy.types.Object, sk_names: list[str], s_ratio: float) -> None:
    ext = arm_obj.data.vrm_addon_extension
    ext.spec_version = "1.0"
    vrm1 = ext.vrm1
    vrm1.meta.vrm_name = "Ride Devil Mascot"
    vrm1.meta.version = "1.0"
    vrm1.meta.authors.add().value = "Ride Studio"
    vrm1.meta.avatar_permission = "everyone"
    vrm1.meta.commercial_usage = "personalNonProfit"
    vrm1.meta.credit_notation = "unnecessary"
    vrm1.meta.modification = "allowModification"
    vrm1.meta.allow_redistribution = False

    hb_root = vrm1.humanoid.human_bones
    bones = [
        "hips", "spine", "chest", "upper_chest", "neck", "head", "left_eye", "right_eye",
        "left_shoulder", "left_upper_arm", "left_lower_arm", "left_hand",
        "right_shoulder", "right_upper_arm", "right_lower_arm", "right_hand",
        "left_upper_leg", "left_lower_leg", "left_foot",
        "right_upper_leg", "right_lower_leg", "right_foot",
    ]
    for side in ("left", "right"):
        bones += [f"{side}_thumb_metacarpal", f"{side}_thumb_proximal", f"{side}_thumb_distal"]
        for fn in ("index", "middle", "ring", "little"):
            bones += [f"{side}_{fn}_proximal", f"{side}_{fn}_intermediate", f"{side}_{fn}_distal"]
    for bn in bones:
        hb = getattr(hb_root, bn, None)
        if hb and bn in arm_obj.data.bones:
            hb.node.bone_name = bn
    if hasattr(hb_root, "update_bone_name_candidates"):
        hb_root.update_bone_name_candidates()
    print(f"[restore] human_bones.error_messages(): {hb_root.error_messages() if hasattr(hb_root, 'error_messages') else []}")

    # Responsive bone-driven 3D eye gaze range for vrm.lookAt
    la = vrm1.look_at
    la.type = "bone"
    la.offset_from_head_bone = (0.0, 0.06 * s_ratio, 0.06 * s_ratio)
    la.range_map_horizontal_inner.input_max_value = 32.0
    la.range_map_horizontal_inner.output_scale = 15.0
    la.range_map_horizontal_outer.input_max_value = 32.0
    la.range_map_horizontal_outer.output_scale = 15.0
    la.range_map_vertical_down.input_max_value = 32.0
    la.range_map_vertical_down.output_scale = 11.0
    la.range_map_vertical_up.input_max_value = 32.0
    la.range_map_vertical_up.output_scale = 11.0

    preset = vrm1.expressions.preset
    for attr in ("aa", "ih", "ou", "ee", "oh", "blink", "blink_left", "blink_right", "happy", "relaxed", "surprised"):
        if attr in sk_names:
            expr = getattr(preset, attr, None)
            if expr is not None:
                b = expr.morph_target_binds.add()
                b.node.mesh_object_name = face.name
                b.index = attr
                b.weight = 1.0

    sb = ext.spring_bone1
    for sname, bns, rad, stiff, drag, grav in (
        ("Ahoge", ("ahoge_1", "ahoge_2"), 0.015, 1.45, 0.42, 0.08),
        ("HairLeft", ("hair_L_1", "hair_L_2"), 0.025, 1.25, 0.48, 0.10),
        ("HairRight", ("hair_R_1", "hair_R_2"), 0.025, 1.25, 0.48, 0.10),
        ("HairBack", ("hair_B_1", "hair_B_2"), 0.028, 1.20, 0.48, 0.10),
        ("BatEarringLeft", ("earring_L_1", "earring_L_2"), 0.008, 1.50, 0.35, 0.25),
        ("BatEarringRight", ("earring_R_1", "earring_R_2"), 0.008, 1.50, 0.35, 0.25),
        ("SkirtFront", ("skirt_F_1", "skirt_F_2"), 0.045, 0.90, 0.55, 0.18),
        ("SkirtBack", ("skirt_B_1", "skirt_B_2"), 0.045, 0.90, 0.55, 0.18),
        ("SkirtLeft", ("skirt_L_1", "skirt_L_2"), 0.045, 0.90, 0.55, 0.18),
        ("SkirtRight", ("skirt_R_1", "skirt_R_2"), 0.045, 0.90, 0.55, 0.18),
    ):
        sp = sb.springs.add()
        sp.vrm_name = sname
        for bn in bns:
            j = sp.joints.add()
            j.node.bone_name = bn
            j.hit_radius = rad * s_ratio
            j.stiffness = stiff
            j.drag_force = drag
            j.gravity_power = grav
            j.gravity_dir = (0.0, 0.0, -1.0)


def render_diagnostic_views(preview_dir: Path, face: bpy.types.Object, s_ratio: float) -> None:
    preview_dir.mkdir(parents=True, exist_ok=True)
    scene = bpy.context.scene
    scene.render.engine = "BLENDER_EEVEE"
    scene.render.resolution_x = 768
    scene.render.resolution_y = 896
    scene.render.image_settings.file_format = "PNG"
    scene.view_settings.view_transform = "Standard"
    scene.world = bpy.data.worlds.new("StudioWorld")
    scene.world.use_nodes = True
    bg = scene.world.node_tree.nodes.get("Background")
    if bg:
        bg.inputs["Color"].default_value = (0.87, 0.88, 0.91, 1.0)
        bg.inputs["Strength"].default_value = 0.48

    def add_area(name: str, loc, target, energy: float, size: float, col):
        ld = bpy.data.lights.new(name, type="AREA")
        ld.energy = energy
        ld.size = size
        ld.color = col
        lo = bpy.data.objects.new(name, ld)
        lo.location = Vector(loc)
        lo.rotation_euler = (Vector(target) - lo.location).to_track_quat("-Z", "Y").to_euler()
        scene.collection.objects.link(lo)

    add_area("KeySoft", (-1.5, -2.2, 2.2), (0.0, 0.0, 1.25), 115.0, 2.0, (1.0, 0.97, 0.95))
    add_area("FillSoft", (1.8, -1.8, 1.6), (0.0, 0.0, 1.20), 44.0, 2.4, (0.94, 0.96, 1.0))
    add_area("RimSoft", (0.2, 2.0, 2.2), (0.0, 0.0, 1.30), 82.0, 1.8, (1.0, 0.93, 0.97))

    cam_d = bpy.data.cameras.new("Cam")
    cam = bpy.data.objects.new("Cam", cam_d)
    scene.collection.objects.link(cam)
    scene.camera = cam

    def shoot(fname: str, pos, target, lens: float = 54.0):
        cam_d.lens = lens
        cam.location = Vector(pos)
        cam.rotation_euler = (Vector(target) - cam.location).to_track_quat("-Z", "Y").to_euler()
        scene.render.filepath = str(preview_dir / fname)
        bpy.ops.render.render(write_still=True)

    hz = 1.375 * s_ratio
    shoot("face_front.png", (0.0, -0.78, hz), (0.0, 0.0, hz - 0.015), 55.0)
    shoot("face_3q.png", (0.48, -0.62, hz + 0.02), (0.0, 0.0, hz - 0.015), 55.0)
    shoot("face_side.png", (0.76, -0.18, hz), (0.0, 0.0, hz - 0.015), 55.0)
    shoot("head_top_back.png", (0.0, 0.56, hz + 0.42), (0.0, 0.0, hz - 0.02), 48.0)

    kbs = face.data.shape_keys.key_blocks
    for kb in kbs:
        if kb.name != "Basis":
            kb.value = 0.0
    kbs["aa"].value = 1.0
    bpy.context.view_layer.update()
    shoot("face_aa_check.png", (0.0, -0.72, hz - 0.01), (0.0, 0.0, hz - 0.03), 58.0)

    kbs["aa"].value = 0.0
    kbs["blink_right"].value = 1.0
    bpy.context.view_layer.update()
    shoot("face_wink_check.png", (0.08, -0.72, hz), (0.0, 0.0, hz - 0.015), 58.0)
    kbs["blink_right"].value = 0.0
    print(f"[restore] rendered 6 diagnostic views to {preview_dir}")


def main() -> None:
    args = parse_args()
    out_path = Path(args.output).resolve()
    out_path.parent.mkdir(parents=True, exist_ok=True)
    tmp_dir = out_path.parent / "_restore_tmp"
    tmp_dir.mkdir(parents=True, exist_ok=True)
    s_ratio = args.scale / 1.30

    try:
        clear_scene()
        ensure_vrm_addon()

        horns, hair, face, body, (orig_base, _orig_mr, _orig_norm), base_px, eye_spheres, heart_3d, mouth_3d = build_semantic_parts(args.input, args.scale)

        # Dedicated high-DPI textures & clean VRM 1.0 MToon anime materials
        body_base = resize_and_pack(orig_base, "MascotBody_2K", 2048, tmp_dir, "JPEG", "sRGB")
        body.data.materials.clear()
        body.data.materials.append(make_tex_mtoon("MascotBodyMat", body_base))

        hair.data.materials.clear()
        hair.data.materials.append(make_tex_mtoon("MascotHairMat", body_base))

        horns.data.materials.clear()
        horns.data.materials.append(make_tex_mtoon("MascotHornMat", body_base))

        _, skin_uv = build_high_dpi_face_texture(face, base_px, heart_3d, tmp_dir, s_ratio)
        eyes, eye_pivots = carve_eye_sockets_and_build_eyes(face, base_px, eye_spheres, tmp_dir, s_ratio)
        earrings = build_crisp_earrings(s_ratio)

        arm_obj, slope_rad = build_armature_apose(args.scale, eye_pivots)
        assign_body_weights_and_bake_tpose(body, arm_obj, slope_rad, args.scale)
        skin_head_objects(arm_obj, horns, hair, face, eyes, earrings, s_ratio)
        sk_names = add_socket_eyelids_and_oral_pocket_shapekeys(face, eye_pivots, eye_spheres, mouth_3d, skin_uv, s_ratio)
        configure_vrm1_extension(arm_obj, face, sk_names, s_ratio)

        if args.save_blend:
            bp = Path(args.save_blend).resolve()
            bp.parent.mkdir(parents=True, exist_ok=True)
            bpy.ops.wm.save_as_mainfile(filepath=str(bp), compress=True)
            print(f"[restore] saved packed Blender project: {bp} ({bp.stat().st_size / (1024 * 1024):.2f} MB)")

        bpy.ops.object.select_all(action="DESELECT")
        for o in (arm_obj, body, face, eyes, hair, horns, earrings):
            o.select_set(True)
        bpy.context.view_layer.objects.active = arm_obj
        res = bpy.ops.export_scene.vrm(
            filepath=str(out_path),
            armature_object_name=arm_obj.name,
            export_invisibles=False,
            export_only_selections=False,
            export_try_sparse_sk=True,
            ignore_warning=True,
        )
        if res != {"FINISHED"}:
            raise RuntimeError(f"bpy.ops.export_scene.vrm returned {res}")
        print(f"[restore] exported photo-aligned VRM 1.0: {out_path} ({out_path.stat().st_size / (1024 * 1024):.2f} MB)")

        if args.copy:
            cp = Path(args.copy).resolve()
            cp.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(out_path, cp)

        if args.preview_dir:
            render_diagnostic_views(Path(args.preview_dir).resolve(), face, s_ratio)
    finally:
        shutil.rmtree(tmp_dir, ignore_errors=True)


if __name__ == "__main__":
    main()
