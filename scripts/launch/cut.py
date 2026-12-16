#!/usr/bin/env python3
"""Cuts the launch video from raw screen recordings, an edit list and music.wav.

Run it through scripts/launch/cut-video.sh (see its header for usage). Steps:

1. Read and check the edit list (edl.py): every cut on the beat grid, speeds within max_speed.
2. Draw the stills (art.py): the studio frame, captions and cards, in Mona Sans.
3. Render each shot to exactly its frame count, per format: 16x9 (1920x1080) and 1x1 (1080x1080).
4. Join the shots, burn in the captions, and lay the music under it, normalised to -14 LUFS with
   true peaks at or under -1 dBTP (two-pass loudnorm).
5. Write <out>-16x9.mp4, <out>-1x1.mp4 (H.264 High, yuv420p, AAC, +faststart) and <out>.srt.
"""

from __future__ import annotations

import argparse
import json
import shutil
import subprocess
import sys
import time
from dataclasses import dataclass
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import edl  # noqa: E402

try:
    import art  # noqa: E402
except ImportError as e:  # pragma: no cover
    sys.exit(f"cut-video needs {e.name}: python3 -m pip install numpy pillow")

TARGET_LUFS = -14.0
TARGET_TP = -1.5  # leaves room for the AAC encoder's overshoot; the files measure <= -1 dBTP
FADE = 0.15  # caption fade, seconds
CARD_FADE = 0.28


@dataclass
class Format:
    name: str
    w: int
    h: int
    box: tuple[int, int, int, int]  # where footage may go: x, y, w, h
    radius: int
    caption_scale: float
    caption_max_w: int
    caption_top: int  # y of a top caption's top edge
    caption_bottom: int  # y of a bottom caption's bottom edge
    card_scale: float
    header: bool


FORMATS = {
    "16x9": Format("16x9", 1920, 1080, (64, 40, 1792, 1000), 22, 1.0, 1700, 64, 1080 - 64, 1.0, False),
    "1x1": Format("1x1", 1080, 1080, (36, 130, 1008, 660), 18, 1.12, 1000, 828, 1080 - 48, 0.74, True),
}


def log(msg: str) -> None:
    print(msg, flush=True)


def run(cmd: list, what: str) -> subprocess.CompletedProcess:
    proc = subprocess.run([str(c) for c in cmd], capture_output=True, text=True)
    if proc.returncode != 0:
        tail = "\n".join(proc.stderr.strip().splitlines()[-15:])
        raise SystemExit(f"ffmpeg failed while {what}:\n{tail}")
    return proc


def probe(path: Path) -> dict:
    out = run(
        ["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries", "stream=width,height:format=duration",
         "-of", "json", path],
        f"reading {path}",
    ).stdout
    info = json.loads(out)
    st = info["streams"][0]
    return {"w": int(st["width"]), "h": int(st["height"]), "duration": float(info["format"]["duration"])}


def even(v: float) -> int:
    return int(round(v / 2)) * 2


def fit(src_w: float, src_h: float, box: tuple[int, int, int, int]) -> tuple[int, int, int, int]:
    bx, by, bw, bh = box
    k = min(bw / src_w, bh / src_h)
    w, h = even(src_w * k), even(src_h * k)
    return bx + even((bw - w) / 2), by + even((bh - h) / 2), w, h


def x264(preset: str, crf: int) -> list[str]:
    return ["-c:v", "libx264", "-preset", preset, "-crf", str(crf), "-pix_fmt", "yuv420p"]


def intermediate() -> list[str]:
    """Per-shot renders: near-lossless and without B-frames, so the shots join frame-exactly."""
    return [*x264("veryfast", 10), "-bf", "0", "-g", "60"]


# --- shots -------------------------------------------------------------------------------------


def speed_chain(shot: edl.Shot, fps: int) -> str:
    """Filters that turn the seeked source (time 0 = the first piece's start) into the shot."""
    t0 = shot.pieces[0].src_start
    if len(shot.pieces) == 1:
        p = shot.pieces[0]
        chain = f"trim=start={p.src_start - t0:.6f}:end={p.src_end - t0:.6f},setpts=(PTS-STARTPTS)/{p.speed:.6f}"
        return f"{chain},fps={fps}"
    k = len(shot.pieces)
    parts = [f"split={k}" + "".join(f"[p{i}]" for i in range(k))]
    for i, p in enumerate(shot.pieces):
        parts.append(
            f"[p{i}]trim=start={p.src_start - t0:.6f}:end={p.src_end - t0:.6f},"
            f"setpts=(PTS-STARTPTS)/{p.speed:.6f}[q{i}]"
        )
    parts.append("".join(f"[q{i}]" for i in range(k)) + f"concat=n={k}:v=1:a=0,fps={fps}")
    return ";".join(parts)


def bg_name(fmt: Format, inner) -> str:
    """The studio background for one window placement: its shadow sits under that window."""
    x, y, w, h = inner
    return f"bg-{fmt.name}-{x}-{y}-{w}x{h}.png"


def render_footage(shot, fmt: Format, inner, assets: Path, out: Path, fps: int, preset: str) -> None:
    ix, iy, iw, ih = inner
    t0 = shot.pieces[0].src_start
    span = shot.pieces[-1].src_end - t0
    crop = ""
    if shot.crop:
        cx, cy, cw, ch = (int(round(v)) for v in shot.crop)
        crop = f"crop={cw}:{ch}:{cx}:{cy},"
    chain = speed_chain(shot, fps)
    # The chain may hold labelled sub-graphs (a ramp); wrap it so it reads [0:v] -> [moving].
    if ";" in chain:
        first, rest = chain.split(";", 1)
        graph = f"[0:v]{crop}{first};{rest}[moving]"
    else:
        graph = f"[0:v]{crop}{chain}[moving]"
    graph += (
        f";[moving]tpad=stop_mode=clone:stop_duration={shot.hold + 1:.3f},"
        f"scale={iw}:{ih}:flags=lanczos,setsar=1,format=gbrap[v]"
        f";[2:v]format=gray[m];[v][m]alphamerge[vm]"
        f";[1:v]format=gbrp[bg];[bg][vm]overlay={ix}:{iy}:format=gbrp,format=yuv420p[out]"
    )
    run(
        ["ffmpeg", "-nostdin", "-v", "error", "-y",
         "-ss", f"{t0:.6f}", "-t", f"{span + 0.5:.6f}", "-i", shot.src,
         "-loop", "1", "-framerate", fps, "-i", assets / bg_name(fmt, inner),
         "-loop", "1", "-framerate", fps, "-i", assets / f"mask-{fmt.name}-{iw}x{ih}.png",
         "-filter_complex", graph, "-map", "[out]", "-frames:v", shot.frames, "-r", fps,
         *intermediate(), "-an", out],
        f"rendering shot {shot.name!r} ({fmt.name})",
    )


def render_card(shot, fmt: Format, layers: list[dict], assets: Path, out: Path, fps: int, beat: float, preset: str) -> None:
    inputs = ["-loop", "1", "-framerate", fps, "-i", assets / f"wall-{fmt.name}.png"]
    graph, last = [], "0:v"
    for i, layer in enumerate(layers, 1):
        inputs += ["-loop", "1", "-framerate", fps, "-i", layer["path"]]
        at = layer["at"] * beat
        graph.append(f"[{i}:v]format=rgba,fade=t=in:st={at:.4f}:d={CARD_FADE}:alpha=1[e{i}]")
        rise = f"{layer['y']}+22*pow(1-min(1\\,max(0\\,(t-{at:.4f})/{CARD_FADE + 0.12})),3)"
        graph.append(f"[{last}][e{i}]overlay=x={layer['x']}:y='{rise}':eval=frame:enable='gte(t,{at:.4f})'[c{i}]")
        last = f"c{i}"
    graph.append(f"[{last}]format=yuv420p[out]")
    run(
        ["ffmpeg", "-nostdin", "-v", "error", "-y", *inputs, "-filter_complex", ";".join(graph), "-map", "[out]",
         "-frames:v", shot.frames, "-r", fps, *intermediate(), "-an", out],
        f"rendering card {shot.name!r} ({fmt.name})",
    )


# --- audio -------------------------------------------------------------------------------------


def normalised_music(music: Path, length: float, out: Path) -> dict:
    base = f"apad,atrim=0:{length:.6f},aformat=sample_rates=48000:channel_layouts=stereo"
    norm = f"loudnorm=I={TARGET_LUFS}:TP={TARGET_TP}:LRA=11"
    first = run(
        ["ffmpeg", "-nostdin", "-hide_banner", "-nostats", "-i", music, "-af", f"{base},{norm}:print_format=json", "-f", "null", "-"],
        "measuring the music's loudness",
    ).stderr
    m = json.loads(first[first.rindex("{") : first.rindex("}") + 1])
    measured = (
        f"measured_I={m['input_i']}:measured_TP={m['input_tp']}:measured_LRA={m['input_lra']}:"
        f"measured_thresh={m['input_thresh']}:offset={m['target_offset']}:linear=true"
    )
    run(
        ["ffmpeg", "-nostdin", "-v", "error", "-y", "-i", music, "-af", f"{base},{norm}:{measured},aresample=48000",
         "-t", f"{length:.6f}", "-c:a", "pcm_s16le", out],
        "normalising the music",
    )
    return m


# --- final -------------------------------------------------------------------------------------


def finish(clean: Path, audio: Path, captions: list[dict], fmt: Format, out: Path, plan: edl.Plan,
           preset: str, crf: int) -> None:
    fps = plan.fps
    inputs = ["-i", clean, "-i", audio]
    graph, last = [], "0:v"
    # Every caption input starts at 0 and runs the whole length, so all inputs advance together
    # (inputs that start late can stall ffmpeg's input queues). Each fades in and out at its time.
    for i, cap in enumerate(captions, 2):
        inputs += ["-loop", "1", "-framerate", fps, "-t", f"{plan.length:.4f}", "-i", cap["path"]]
        graph.append(
            f"[{i}:v]format=rgba,fade=t=in:st={cap['start']:.4f}:d={FADE}:alpha=1,"
            f"fade=t=out:st={max(cap['start'], cap['end'] - FADE):.4f}:d={FADE}:alpha=1[k{i}]"
        )
        graph.append(
            f"[{last}][k{i}]overlay=x={cap['x']}:y={cap['y']}:"
            f"enable='between(t,{cap['start']:.4f},{cap['end']:.4f})'[o{i}]"
        )
        last = f"o{i}"
    graph.append(f"[{last}]format=yuv420p[out]")
    run(
        ["ffmpeg", "-nostdin", "-v", "error", "-y", *inputs, "-filter_complex", ";".join(graph),
         "-map", "[out]", "-map", "1:a", "-frames:v", plan.frames, "-r", fps,
         *x264(preset, crf), "-profile:v", "high", "-g", 2 * fps,
         "-c:a", "aac", "-b:a", "256k", "-ar", 48000, "-ac", 2,
         "-t", f"{plan.length:.6f}", "-movflags", "+faststart", out],
        f"finishing {out.name}",
    )


# --- main --------------------------------------------------------------------------------------


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(prog="cut-video.sh", description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("edit", type=Path, help="the edit list (JSON)")
    ap.add_argument("--out-dir", type=Path, help="write the outputs here instead of the edit list's out")
    ap.add_argument("--formats", default="16x9,1x1", help="comma-separated: 16x9, 1x1 (default both)")
    ap.add_argument("--var", action="append", default=[], metavar="NAME=VALUE", help="fill {NAME} in cards and captions")
    ap.add_argument("--preset", default="slow", help="x264 preset for the final encode (default slow)")
    ap.add_argument("--crf", type=int, default=18, help="x264 CRF for the final encode (default 18)")
    ap.add_argument("--keep-work", action="store_true", help="keep <out>-work/ (per-shot renders, stills, plan.json)")
    args = ap.parse_args(argv)

    for tool in ("ffmpeg", "ffprobe"):
        if not shutil.which(tool):
            raise SystemExit(f"{tool} is needed (brew install ffmpeg)")
    overrides = {}
    for v in args.var:
        name, sep, value = v.partition("=")
        if not sep:
            raise SystemExit(f"--var takes NAME=VALUE, not {v!r}")
        overrides[name] = value
    try:
        plan = edl.load(args.edit, overrides)
    except edl.EditError as e:
        raise SystemExit(f"edit list: {e}")
    formats = []
    for name in args.formats.split(","):
        if name not in FORMATS:
            raise SystemExit(f"unknown format {name!r}; use 16x9 and/or 1x1")
        formats.append(FORMATS[name])
    if args.out_dir:
        plan.out = args.out_dir / plan.out.name
    if not plan.music.exists():
        raise SystemExit(f"no music at {plan.music}; make it with: python3 scripts/launch/make-music.py --out {plan.music}")

    started = time.monotonic()
    out = plan.out
    out.parent.mkdir(parents=True, exist_ok=True)
    work = out.parent / f"{out.name}-work"
    if work.exists():
        shutil.rmtree(work)
    assets = work / "stills"
    assets.mkdir(parents=True)

    # Sources: they must exist and hold every second the edit asks for.
    sources = {}
    for shot in plan.shots:
        if shot.kind != "footage":
            continue
        if not shot.src.exists():
            raise SystemExit(f"{shot.name}: no recording at {shot.src}")
        info = sources.setdefault(shot.src, probe(shot.src))
        need = shot.pieces[-1].src_end
        if need > info["duration"] + 0.05:
            raise SystemExit(
                f"{shot.name}: needs the recording up to {need:.3f} s, but {shot.src.name} is {info['duration']:.3f} s"
            )

    # Stills.
    layout = {"shots": [], "captions": {}, "formats": [f.name for f in formats], "font": art.font_name()}
    for fmt in formats:
        art.wall(fmt.w, fmt.h).save(assets / f"wall-{fmt.name}.png")
    for shot in plan.shots:
        entry = {"name": shot.name, "kind": shot.kind, "start": shot.start, "end": shot.end,
                 "frame_start": shot.frame_start, "frame_end": shot.frame_end, "inner": {}}
        if shot.kind == "footage":
            info = sources[shot.src]
            sw, sh = (shot.crop[2], shot.crop[3]) if shot.crop else (info["w"], info["h"])
            entry["source_size"] = [sw, sh]
            entry["fit"] = shot.fit
            entry["pieces"] = [p.__dict__ for p in shot.pieces]
            for fmt in formats:
                inner = fit(sw, sh, fmt.box)
                entry["inner"][fmt.name] = list(inner)
                bg = assets / bg_name(fmt, inner)
                if not bg.exists():
                    art.studio_background(fmt.w, fmt.h, inner, fmt.radius, header=fmt.header).save(bg)
                mask = assets / f"mask-{fmt.name}-{inner[2]}x{inner[3]}.png"
                if not mask.exists():
                    art.rounded_mask(inner[2], inner[3], fmt.radius).save(mask)
        else:
            entry["card"] = shot.card
            entry["layers"] = {}
            for fmt in formats:
                layers = []
                for k, layer in enumerate(art.card_layers(shot.card, fmt.w, fmt.h, fmt.card_scale)):
                    path = assets / f"card-{shot.index:02d}-{fmt.name}-{k}.png"
                    layer.image.save(path)
                    layers.append({"path": str(path), "x": layer.x, "y": layer.y, "at": layer.at})
                entry["layers"][fmt.name] = layers
        layout["shots"].append(entry)

    caps_by_fmt = {}
    for fmt in formats:
        caps = []
        for i, cap in enumerate(plan.captions):
            img = art.caption(cap.text, cap.label, fmt.caption_max_w, fmt.caption_scale)
            path = assets / f"caption-{i:02d}-{fmt.name}.png"
            img.save(path)
            x = (fmt.w - img.width) // 2
            if fmt.name == "1x1":  # the square has its own caption band under the window
                band_top, band_bottom = fmt.box[1] + fmt.box[3], fmt.h
                y = band_top + (band_bottom - band_top - img.height) // 2
            elif cap.position == "top":
                y = fmt.caption_top
            else:
                y = fmt.caption_bottom - img.height
            caps.append({"path": str(path), "x": x, "y": y, "start": cap.start, "end": cap.end})
        caps_by_fmt[fmt.name] = caps
        layout["captions"][fmt.name] = [[c["x"], c["y"], *image_size(c["path"])] for c in caps]

    # Shots, joined per format.
    for fmt in formats:
        shots_dir = work / fmt.name
        shots_dir.mkdir()
        lines = []
        for shot, entry in zip(plan.shots, layout["shots"]):
            path = shots_dir / f"shot-{shot.index:02d}.mp4"
            log(f"  {fmt.name}  {shot.start:6.3f}-{shot.end:6.3f} s  {shot.name}")
            if shot.kind == "footage":
                render_footage(shot, fmt, entry["inner"][fmt.name], assets, path, plan.fps, "veryfast")
            else:
                render_card(shot, fmt, entry["layers"][fmt.name], assets, path, plan.fps, plan.beat, "veryfast")
            lines.append(f"file '{path.name}'")
        (shots_dir / "shots.txt").write_text("\n".join(lines) + "\n")
        run(["ffmpeg", "-nostdin", "-v", "error", "-y", "-f", "concat", "-safe", "0", "-i", shots_dir / "shots.txt",
             "-r", plan.fps, *intermediate(), work / f"clean-{fmt.name}.mp4"], f"joining the {fmt.name} shots")

    audio = work / "music-normalised.wav"
    measured = normalised_music(plan.music, plan.length, audio)

    outputs = []
    for fmt in formats:
        dest = out.parent / f"{out.name}-{fmt.name}.mp4"
        finish(work / f"clean-{fmt.name}.mp4", audio, caps_by_fmt[fmt.name], fmt, dest, plan, args.preset, args.crf)
        outputs.append(dest)
    srt_path = out.parent / f"{out.name}.srt"
    srt_path.write_text(edl.srt(plan.captions))
    layout["music"] = {"source": str(plan.music), "input_i": measured["input_i"], "target": TARGET_LUFS}
    (work / "plan.json").write_text(json.dumps(layout, indent=2))

    sped = []
    for s in plan.shots:
        if s.sped_up:
            peak = max(p.speed for p in s.pieces)
            sped.append(f"{s.name} ({peak:.2f}x)" if s.fit == "speed" else f"{s.name} (ramp to {peak:.2f}x)")
    log("")
    for o in outputs:
        log(f"wrote {o}")
    log(f"wrote {srt_path}")
    log(f"{plan.length:.3f} s, {plan.bpm:g} BPM, {len(plan.shots)} shots, {len(plan.captions)} captions, "
        f"font {art.font_name()}, {time.monotonic() - started:.0f} s to render")
    if sped:
        log("sped up: " + ", ".join(sped) + "  -> say so in the alt text; never call the video real time")
    else:
        log("sped up: nothing (real time throughout)")
    if not args.keep_work:
        shutil.rmtree(work)
    return 0


def image_size(path: str) -> list[int]:
    from PIL import Image

    with Image.open(path) as im:
        return [im.width, im.height]


if __name__ == "__main__":
    sys.exit(main())
