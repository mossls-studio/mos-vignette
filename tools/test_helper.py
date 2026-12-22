#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright (C) 2026 MOSSLS
"""mos_暗角 / mos_vignette v1.0.0 协议、算法与 EffectCraft 端到端测试。

用法：
  python3 tools/test_helper.py [dist/effectcraft-helper-mos-vignette]
"""

import array
import json
import math
import os
import queue
import struct
import subprocess
import sys
import tempfile
import threading
import time

from PIL import Image

PROTO = 1
EFFECT = "mos.vignette"
HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT_DIR = os.path.join(HERE, "tests", "out")
EC_CLI = "/run/media/koggua/43B58C294509EAD9/ruanjian/EffectCraft/effectcraft-cli"


class Helper:
    def __init__(self, exe, env_extra=None):
        env = dict(os.environ)
        # Prevent host user mos-suite.json from interfering when explicitly testing MOS_LANG.
        if env_extra:
            env.update(env_extra)
        self.proc = subprocess.Popen(
            [exe, "--effectcraft-helper"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            bufsize=0,
            env=env,
        )
        self.q = queue.Queue()
        threading.Thread(target=self._read, daemon=True).start()

    def _read(self):
        for raw in self.proc.stdout:
            line = raw.decode("utf-8", "replace").strip()
            if not line:
                continue
            if line.startswith("@ec-helper "):
                line = line[len("@ec-helper "):]
            try:
                self.q.put(json.loads(line))
            except ValueError:
                self.q.put({"op": "@@raw", "line": line})

    def send(self, obj):
        self.proc.stdin.write((json.dumps(obj) + "\n").encode("utf-8"))
        self.proc.stdin.flush()

    def recv(self, timeout=15.0):
        return self.q.get(timeout=timeout)

    def close(self):
        try:
            self.send({"op": "shutdown"})
        except OSError:
            pass
        try:
            self.proc.stdin.close()
        except OSError:
            pass
        try:
            self.proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            self.proc.kill()


def make_params(w=320, h=180, origin=(0.0, 0.0), **overrides):
    """Flat indices 0..15 matching helper/src/manifest.rs."""
    ox, oy = origin
    defaults = [
        75.0,                        # 0: opacity
        75.0,                        # 1: radius
        45.0,                        # 2: feather
        100.0,                       # 3: roundness
        ox + w * 0.5, oy + h * 0.5,  # 4..5: center (buffer px)
        1.0,                         # 6: aspect_ratio
        0.0,                         # 7: blend_mode
        0.0, 0.0, 0.0, 1.0,          # 8..11: color RGBA
        -2.0,                        # 12: exposure_darken (EV)
        0.0,                         # 13: invert
        1.0,                         # 14: preserve_alpha
        100.0,                       # 15: mix
    ]
    idx = {
        "opacity": 0,
        "radius": 1,
        "feather": 2,
        "roundness": 3,
        "center_x": 4,
        "center_y": 5,
        "aspect_ratio": 6,
        "blend_mode": 7,
        "exposure_darken": 12,
        "invert": 13,
        "preserve_alpha": 14,
        "mix": 15,
    }
    p = list(defaults)
    if "color" in overrides:
        col = overrides.pop("color")
        p[8:12] = [float(c) for c in col]
    if "center" in overrides:
        cx, cy = overrides.pop("center")
        p[4] = float(cx)
        p[5] = float(cy)
    for k, v in overrides.items():
        p[idx[k]] = float(v)
    return p


def write_frame(fh, offset, floats):
    arr = array.array("f", floats)
    if sys.byteorder != "little":
        arr.byteswap()
    fh.seek(offset)
    fh.write(arr.tobytes())
    fh.flush()


def read_frame(fh, offset, n_floats):
    fh.seek(offset)
    raw = fh.read(n_floats * 4)
    assert len(raw) == n_floats * 4, f"short read: {len(raw)} != {n_floats * 4}"
    arr = array.array("f")
    arr.frombytes(raw)
    if sys.byteorder != "little":
        arr.byteswap()
    return arr


def render_once(h, fh, w, src_floats, flat, origin=(0.0, 0.0), scale=1.0, layer_size=None):
    height = (len(src_floats) // 4) // w
    if layer_size is None:
        layer_size = [w / scale, height / scale]
    write_frame(fh, 0, src_floats)
    h.send({
        "op": "render",
        "effect": EFFECT,
        "instance": 1,
        "time": 0.0,
        "frame": {
            "offset": 0,
            "width": w,
            "height": height,
            "origin": list(origin),
            "scale": scale,
        },
        "layer_size": list(layer_size),
        "flat": flat,
        "texts": [],
        "frame_rate": 24.0,
        "frame_range": [0.0, 10.0],
    })
    rep = h.recv()
    assert rep.get("op") == "done", f"render failed: {rep}"
    return read_frame(fh, 0, len(src_floats))


def px(buf, w, x, y):
    i = (y * w + x) * 4
    return (buf[i], buf[i + 1], buf[i + 2], buf[i + 3])


def make_test_scene(w, h):
    """Bright warm textured gradient scene so vignette visuals are easy to inspect."""
    out = array.array("f", [0.0]) * (w * h * 4)
    for y in range(h):
        ny = y / max(1, h - 1)
        for x in range(w):
            nx = x / max(1, w - 1)
            checker = 0.06 if ((x // 24 + y // 24) % 2 == 0) else -0.06
            r = min(1.0, max(0.0, 0.85 - 0.15 * ny + 0.10 * nx + checker))
            g = min(1.0, max(0.0, 0.72 - 0.10 * nx + 0.08 * (1.0 - ny) + checker))
            b = min(1.0, max(0.0, 0.58 + 0.25 * ny - 0.08 * nx + checker))
            i = (y * w + x) * 4
            out[i] = r
            out[i + 1] = g
            out[i + 2] = b
            out[i + 3] = 1.0
    return out


def save_rgba_png(buf, w, h, path):
    data = bytearray(w * h * 4)
    for i in range(w * h):
        a = min(1.0, max(0.0, buf[i * 4 + 3]))
        if a > 1e-6:
            r = buf[i * 4] / a
            g = buf[i * 4 + 1] / a
            b = buf[i * 4 + 2] / a
        else:
            r = g = b = 0.0
        data[i * 4] = int(min(1.0, max(0.0, r)) * 255.0 + 0.5)
        data[i * 4 + 1] = int(min(1.0, max(0.0, g)) * 255.0 + 0.5)
        data[i * 4 + 2] = int(min(1.0, max(0.0, b)) * 255.0 + 0.5)
        data[i * 4 + 3] = int(a * 255.0 + 0.5)
    Image.frombytes("RGBA", (w, h), bytes(data)).save(path)


def validate_manifest(exe, lang_code, expect_name, expect_category):
    with tempfile.TemporaryDirectory() as tmp:
        frames_path = os.path.join(tmp, "frames.raw")
        open(frames_path, "wb").close()
        h = Helper(exe, env_extra={"MOS_LANG": lang_code, "EFFECTCRAFT_HELPER_STATE_DIR": tmp})
        try:
            h.send({"op": "hello", "version": PROTO, "frames": frames_path})
            hello = h.recv()
            assert hello["op"] == "hello", hello
            assert hello["version"] == PROTO, hello
            assert hello["name"] == expect_name, (lang_code, hello)
            assert hello["helper_version"] == "1.0.0", hello

            h.send({"op": "describe"})
            desc = h.recv()
            assert desc["op"] == "effects", desc
            assert desc["errors"] == [], desc
            assert len(desc["effects"]) == 1, desc
            eff = desc["effects"][0]
            assert eff["padding"] is False, eff
            m = eff["manifest"]
            assert m["api"] == 2, m
            assert m["id"] == EFFECT, m
            assert m["name"] == expect_name, (lang_code, m["name"])
            assert m["category"] == expect_category, (lang_code, m["category"])
            assert m["description"].strip(), m

            slots = 0
            for p in m["params"]:
                assert p["id"] and p["name"], p
                t = p["type"]
                if t == "slider":
                    assert p["min"] <= p["default"] <= p["max"], p
                    if "sliderMin" in p and "sliderMax" in p:
                        assert p["sliderMin"] <= p["sliderMax"], p
                    slots += 1
                elif t == "popup":
                    assert isinstance(p["default"], int) and 0 <= p["default"] < len(p["options"]), p
                    slots += 1
                elif t in ("angle", "checkbox", "layer"):
                    slots += 1
                elif t == "point":
                    slots += 2
                elif t == "point3":
                    slots += 3
                elif t == "color":
                    slots += 4
                elif t in ("text", "hidden"):
                    pass
                else:
                    raise AssertionError(f"unexpected type {t}")
            assert slots == 16, slots

            h.send({"op": "ping"})
            assert h.recv()["op"] == "pong"

            h.send({
                "op": "padding",
                "effect": EFFECT,
                "instance": 1,
                "time": 0.0,
                "scale": 1.0,
                "layer_size": [1920.0, 1080.0],
                "flat": make_params(1920, 1080),
                "texts": [],
            })
            pad = h.recv()
            assert pad["op"] == "padding" and pad["pixels"] == 0, pad
            return m
        finally:
            h.close()


def test_manifests(exe):
    m_zh = validate_manifest(exe, "zh", "mos_暗角", "MOS 风格化")
    m_en = validate_manifest(exe, "en", "mos_vignette", "MOS Stylize")
    assert len(m_zh["params"]) == len(m_en["params"])
    for pz, pe in zip(m_zh["params"], m_en["params"]):
        assert pz["id"] == pe["id"]
        assert pz["type"] == pe["type"]
        if pz["type"] == "popup":
            assert len(pz["options"]) == len(pe["options"]) == 4
        if "group" in pz or "group" in pe:
            assert pz.get("group") != pe.get("group"), (pz, pe)
    print(f"[PASS] zh/en manifest schema verified ({len(m_zh['params'])} params, 16 flat slots, padding=false)")


def test_algorithms_and_samples(exe):
    os.makedirs(OUT_DIR, exist_ok=True)
    with tempfile.TemporaryDirectory() as tmp:
        frames_path = os.path.join(tmp, "frames.raw")
        fh = open(frames_path, "w+b")
        h = Helper(exe, env_extra={"MOS_LANG": "en", "EFFECTCRAFT_HELPER_STATE_DIR": tmp})
        try:
            h.send({"op": "hello", "version": PROTO, "frames": frames_path})
            assert h.recv()["op"] == "hello"

            w, ht = 320, 180
            scene = make_test_scene(w, ht)

            # 1. Normal mode tinting + visual sample
            white = array.array("f", [0.8, 0.8, 0.8, 1.0]) * (w * ht)
            out_n = render_once(h, fh, w, white, make_params(w, ht, opacity=100.0, blend_mode=0, color=[0.2, 0.1, 0.5, 1.0]))
            c = px(out_n, w, w // 2, ht // 2)
            k = px(out_n, w, 0, 0)
            assert abs(c[0] - 0.8) < 1e-4 and abs(c[2] - 0.8) < 1e-4, c
            assert abs(k[0] - 0.2) < 1e-4 and abs(k[1] - 0.1) < 1e-4 and abs(k[2] - 0.5) < 1e-4, k
            save_rgba_png(render_once(h, fh, w, scene, make_params(w, ht, opacity=80.0, blend_mode=0)), w, ht, os.path.join(OUT_DIR, "vignette_normal.png"))

            # 2. Multiply mode (rich colored optical vignette)
            hdr = array.array("f", [2.0, 1.5, 0.5, 1.0]) * (w * ht)
            out_m = render_once(h, fh, w, hdr, make_params(w, ht, opacity=100.0, radius=40.0, feather=20.0, blend_mode=1, color=[0.5, 0.2, 1.0, 1.0]))
            km = px(out_m, w, 0, 0)
            assert abs(km[0] - 1.0) < 1e-4 and abs(km[1] - 0.3) < 1e-4 and abs(km[2] - 0.5) < 1e-4, km
            save_rgba_png(render_once(h, fh, w, scene, make_params(w, ht, opacity=85.0, blend_mode=1, color=[0.18, 0.08, 0.28, 1.0])), w, ht, os.path.join(OUT_DIR, "vignette_multiply_tinted.png"))

            # 3. Soft Light mode (neutral gray identity in HDR + gentle darkening with black)
            out_sl_id = render_once(h, fh, w, hdr, make_params(w, ht, opacity=100.0, radius=40.0, feather=20.0, blend_mode=2, color=[0.5, 0.5, 0.5, 1.0]))
            ksl = px(out_sl_id, w, 0, 0)
            assert abs(ksl[0] - 2.0) < 1e-4 and abs(ksl[1] - 1.5) < 1e-4 and abs(ksl[2] - 0.5) < 1e-4, ksl
            mid = array.array("f", [0.5, 0.5, 0.5, 1.0]) * (w * ht)
            out_sl_dk = render_once(h, fh, w, mid, make_params(w, ht, opacity=100.0, radius=40.0, feather=20.0, blend_mode=2, color=[0.0, 0.0, 0.0, 1.0]))
            assert abs(px(out_sl_dk, w, 0, 0)[0] - 0.25) < 1e-4
            save_rgba_png(render_once(h, fh, w, scene, make_params(w, ht, opacity=95.0, blend_mode=2, color=[0.0, 0.0, 0.0, 1.0])), w, ht, os.path.join(OUT_DIR, "vignette_softlight.png"))

            # 4. Exposure Darken mode (true linear-light EV, HDR hue/saturation preserved)
            hdr_sat = array.array("f", [4.0, 1.0, 0.5, 1.0]) * (w * ht)
            out_ev = render_once(h, fh, w, hdr_sat, make_params(w, ht, opacity=100.0, radius=40.0, feather=20.0, blend_mode=3, exposure_darken=-2.0))
            ke = px(out_ev, w, 0, 0)
            assert abs(ke[0] - 1.0) < 1e-4 and abs(ke[1] - 0.25) < 1e-4 and abs(ke[2] - 0.125) < 1e-4, ke
            assert abs(ke[0] / ke[1] - 4.0) < 1e-4 and abs(ke[1] / ke[2] - 2.0) < 1e-4
            save_rgba_png(render_once(h, fh, w, scene, make_params(w, ht, opacity=100.0, blend_mode=3, exposure_darken=-2.5)), w, ht, os.path.join(OUT_DIR, "vignette_exposure_darken.png"))

            # 5. Roundness: box (0%) > squircle (50%) > circle (100%) at diagonal corner
            sq_w, sq_h = 200, 200
            ones_sq = array.array("f", [1.0, 1.0, 1.0, 1.0]) * (sq_w * sq_h)
            r_vals = []
            for r in (0.0, 50.0, 100.0):
                out_r = render_once(h, fh, sq_w, ones_sq, make_params(sq_w, sq_h, opacity=100.0, radius=90.0, feather=15.0, roundness=r))
                r_vals.append(px(out_r, sq_w, 174, 174)[0])
            assert r_vals[0] > 0.95 and r_vals[0] > r_vals[1] > r_vals[2] and r_vals[2] < 0.05, r_vals
            save_rgba_png(render_once(h, fh, w, scene, make_params(w, ht, opacity=85.0, radius=82.0, feather=25.0, roundness=0.0)), w, ht, os.path.join(OUT_DIR, "vignette_box_roundness0.png"))

            # 6. Center offset
            out_off = render_once(h, fh, w, white, make_params(w, ht, opacity=100.0, radius=60.0, feather=40.0, center=(w * 0.8, ht * 0.5)))
            left_l = px(out_off, w, 10, ht // 2)[0]
            right_r = px(out_off, w, w - 10, ht // 2)[0]
            assert right_r > left_l + 0.5, (left_l, right_r)

            # 7. Aspect ratio (wide vs tall on square frame)
            out_wide = render_once(h, fh, sq_w, ones_sq, make_params(sq_w, sq_h, opacity=100.0, radius=100.0, aspect_ratio=2.0))
            assert px(out_wide, sq_w, sq_w - 1, sq_h // 2)[0] > px(out_wide, sq_w, sq_w // 2, sq_h - 1)[0] + 0.3
            out_tall = render_once(h, fh, sq_w, ones_sq, make_params(sq_w, sq_h, opacity=100.0, radius=100.0, aspect_ratio=0.5))
            assert px(out_tall, sq_w, sq_w // 2, sq_h - 1)[0] > px(out_tall, sq_w, sq_w - 1, sq_h // 2)[0] + 0.5

            # 8. Invert spotlight
            out_inv = render_once(h, fh, w, white, make_params(w, ht, opacity=100.0, radius=55.0, feather=30.0, invert=1.0, color=[1.0, 1.0, 1.0, 1.0]))
            assert abs(px(out_inv, w, w // 2, ht // 2)[0] - 1.0) < 1e-4
            assert abs(px(out_inv, w, 0, 0)[0] - 0.8) < 1e-4
            save_rgba_png(render_once(h, fh, w, scene, make_params(w, ht, opacity=80.0, radius=55.0, feather=40.0, invert=1.0, color=[1.0, 0.96, 0.88, 1.0])), w, ht, os.path.join(OUT_DIR, "vignette_invert_spotlight.png"))

            # 9. Preserve alpha (true vs false)
            trans = array.array("f", [0.0, 0.0, 0.0, 0.0]) * (w * ht)
            out_pa_t = render_once(h, fh, w, trans, make_params(w, ht, opacity=80.0, color=[0.4, 0.1, 0.2, 1.0], preserve_alpha=1.0))
            assert px(out_pa_t, w, 0, 0) == (0.0, 0.0, 0.0, 0.0)
            out_pa_f = render_once(h, fh, w, trans, make_params(w, ht, opacity=80.0, color=[0.4, 0.1, 0.2, 1.0], preserve_alpha=0.0))
            kpf = px(out_pa_f, w, 0, 0)
            assert abs(kpf[3] - 0.8) < 1e-4 and abs(kpf[0] - 0.32) < 1e-4, kpf
            # Exposure darken with preserve_alpha=false darkens transparent corners to matte
            out_ev_a = render_once(h, fh, w, trans, make_params(w, ht, opacity=100.0, radius=40.0, feather=20.0, blend_mode=3, exposure_darken=-2.0, preserve_alpha=0.0))
            assert abs(px(out_ev_a, w, 0, 0)[3] - 0.75) < 1e-4

            # 10. mix = 0 bit-exact identity (even containing NaN/Inf!)
            weird = array.array("f", [0.123, math.nan, math.inf, 0.5, -math.inf, 2.5, -0.3, 1.0] * 16)
            out_id = render_once(h, fh, 8, weird, make_params(8, 4, mix=0.0))
            assert struct.pack("<" + "f" * len(weird), *weird) == struct.pack("<" + "f" * len(out_id), *out_id)

            # 11. scale=0.5 + non-zero origin invariance
            full_s = render_once(h, fh, 160, array.array("f", [1.0, 1.0, 1.0, 1.0]) * (160 * 90), make_params(160, 90, origin=(10.0, 6.0), center=(60.0, 40.0), aspect_ratio=1.5), origin=(10.0, 6.0), scale=1.0, layer_size=(160.0, 90.0))
            half_s = render_once(h, fh, 80, array.array("f", [1.0, 1.0, 1.0, 1.0]) * (80 * 45), make_params(80, 45, origin=(5.0, 3.0), center=(30.0, 20.0), aspect_ratio=1.5), origin=(5.0, 3.0), scale=0.5, layer_size=(160.0, 90.0))
            assert abs(px(full_s, 160, 150, 40)[0] - px(half_s, 80, 75, 20)[0]) < 0.03

            # 12. NaN / Inf / negative alpha / out-of-range color sanitization across all 4 modes
            dirty = array.array("f", [math.nan, math.inf, -math.inf, 1.0, 1.0, 2.0, 3.0, math.nan, 0.5, 0.5, 0.5, -0.5, 0.5, 0.5, 0.5, 2.0] * 16)
            for bm in range(4):
                out_d = render_once(h, fh, 8, dirty, make_params(8, 8, blend_mode=bm, opacity=100.0, radius=0.0, feather=20.0, preserve_alpha=0.0, color=[-5.0, 0.3, 50.0, 2.0]))
                for idx_v, v in enumerate(out_d):
                    assert math.isfinite(v), f"non-finite value at mode={bm} i={idx_v}: {v}"
                for p_i in range(0, len(out_d), 4):
                    assert 0.0 <= out_d[p_i + 3] <= 1.0

            # 13. 1080p performance check
            hd_w, hd_h = 1920, 1080
            hd_buf = array.array("f", [0.8, 0.7, 0.6, 1.0]) * (hd_w * hd_h)
            t0 = time.perf_counter()
            render_once(h, fh, hd_w, hd_buf, make_params(hd_w, hd_h, roundness=50.0, blend_mode=3, exposure_darken=-2.0))
            ms = (time.perf_counter() - t0) * 1000.0
            print(f"[PASS] algorithms, HDR, NaN/Inf, scale=0.5, alpha & roundness verified (1080p render+IPC: {ms:.1f} ms)")
        finally:
            h.close()
            fh.close()


def test_effectcraft_e2e(exe):
    assert os.path.isfile(EC_CLI), f"effectcraft-cli not found: {EC_CLI}"
    os.makedirs(OUT_DIR, exist_ok=True)
    out_stem = os.path.join(OUT_DIR, "vignette_e2e_effectcraft")
    expected_png = out_stem + "_00000.png"
    for candidate in (expected_png, out_stem + ".png"):
        if os.path.exists(candidate):
            os.remove(candidate)

    cmds = [
        {"command": "comp.new", "params": {"name": "VignetteE2E", "width": 640, "height": 360, "frameRate": 24, "duration": 1.0}},
        {"command": "layer.newSolid", "params": {"name": "Card", "color": [0.92, 0.84, 0.72], "width": 640, "height": 360}},
        {"command": "effect.apply", "params": {"effect": EFFECT}},
        {"command": "renderQueue.add", "params": {
            "comp": "VignetteE2E",
            "format": "png",
            "output": out_stem + ".png",
            "timeSpan": "custom",
            "start": 0.0,
            "end": 1.0 / 24.0,
        }},
        {"command": "renderQueue.render", "params": {"wait": True}},
    ]
    env = dict(os.environ)
    env["EFFECTCRAFT_HELPERS"] = "1"
    env["EFFECTCRAFT_HELPER_PATH"] = os.path.abspath(exe)

    res = subprocess.run(
        [EC_CLI, "run", "--commands", "-"],
        input=json.dumps(cmds),
        text=True,
        capture_output=True,
        env=env,
        timeout=120,
    )
    if res.returncode != 0:
        raise AssertionError(f"effectcraft-cli failed (rc={res.returncode}):\nSTDOUT:\n{res.stdout}\nSTDERR:\n{res.stderr}")

    png_path = expected_png if os.path.isfile(expected_png) else (out_stem + ".png")
    assert os.path.isfile(png_path), f"rendered PNG missing; stdout={res.stdout} stderr={res.stderr}"
    assert os.path.getsize(png_path) > 1000, f"rendered PNG unexpectedly small: {png_path}"

    img = Image.open(png_path).convert("RGB")
    assert img.size == (640, 360), img.size
    center = img.getpixel((320, 180))
    corner = img.getpixel((2, 2))
    assert sum(center) > sum(corner) + 250, f"vignette did not darken corners: center={center}, corner={corner}"
    print(f"[PASS] effectcraft-cli E2E rendered {png_path} ({os.path.getsize(png_path)} bytes, center={center}, corner={corner})")


def main():
    exe = sys.argv[1] if len(sys.argv) > 1 else os.path.join(HERE, "dist", "effectcraft-helper-mos-vignette")
    exe = os.path.abspath(exe)
    assert os.path.isfile(exe), f"binary not found: {exe}"
    test_manifests(exe)
    test_algorithms_and_samples(exe)
    test_effectcraft_e2e(exe)
    print("ALL CHECKS PASSED")


if __name__ == "__main__":
    main()
