"""Still images for the launch video: the studio frame, captions, cards and the glide mark.

Rendered with Pillow, which can set Mona Sans's weight and width axes (libass and ffmpeg's
drawtext only see the variable font's default, ExtraLight). Colors and the mark come from the
app (shell/Sources/UI/Theme.swift, Mark.swift and docs/design/2026-12-16-glass/mark.html).
"""

from __future__ import annotations

import math
from dataclasses import dataclass
from pathlib import Path

import numpy as np
from PIL import Image, ImageDraw, ImageFilter, ImageFont

# --- palette (Theme.swift: Accent, Palette.dark; mark.html: .wall) ------------------------------
INK = (16, 19, 28)  # Accent.onAccent, #10131C
WHITE = (255, 255, 255)
ACCENT = (147, 197, 253)  # Accent.solid, #93C5FD
SKY_START = (125, 211, 252)  # #7DD3FC
SKY_END = (167, 139, 250)  # #A78BFA
MARK_STROKE = (125, 211, 252)  # #7DD3FC
MARK_DOT = (165, 180, 252)  # #A5B4FC
WALL_FROM, WALL_TO = (27, 34, 54), (42, 31, 51)  # #1b2236 -> #2a1f33
WALL_GLOW_A = (59, 74, 122)  # #3b4a7a at 15% 10%
WALL_GLOW_B = (122, 59, 94)  # #7a3b5e at 90% 90%

FONT_CANDIDATES = [
    Path.home() / "Library/Fonts/Mona-Sans.ttf",
    Path("/Library/Fonts/Mona-Sans.ttf"),
    Path.home() / "Library/Fonts/MonaSans.ttf",
    Path("/Library/Fonts/SF-Pro.ttf"),
    Path.home() / "Library/Fonts/SF-Pro.ttf",
    Path("/System/Library/Fonts/SFNS.ttf"),
]


def font_path() -> Path:
    for p in FONT_CANDIDATES:
        if p.exists():
            return p
    raise FileNotFoundError("no Mona Sans or SF Pro font found; install Mona Sans in ~/Library/Fonts")


def font(size: float, weight: int = 400, width: int = 100) -> ImageFont.FreeTypeFont:
    """The brand font at `size` px, with its variable axes set (weight 200-900, width 75-125)."""
    f = ImageFont.truetype(str(font_path()), max(1, int(round(size))))
    try:
        axes = f.get_variation_axes()
    except OSError:
        return f  # a static font
    values = []
    for axis in axes:
        name = axis["name"].decode() if isinstance(axis["name"], bytes) else str(axis["name"])
        want = {"Weight": weight, "Width": width}.get(name, axis["default"])
        values.append(min(max(want, axis["minimum"]), axis["maximum"]))
    f.set_variation_by_axes(values)
    return f


def font_name() -> str:
    return font_path().stem


# --- backgrounds -------------------------------------------------------------------------------


def wall(w: int, h: int, seed: int = 7) -> Image.Image:
    """The dark "wall" from mark.html: a 135-degree gradient with two soft glows, dithered so
    the encoder doesn't band it."""
    y, x = np.mgrid[0:h, 0:w].astype(np.float64)
    u = (x / w + y / h) / 2
    base = np.array(WALL_FROM) * (1 - u[..., None]) + np.array(WALL_TO) * u[..., None]

    def glow(cx, cy, rx, ry, color, stop=0.55):
        d = np.sqrt(((x - cx * w) / (rx * w)) ** 2 + ((y - cy * h) / (ry * h)) ** 2)
        a = np.clip(1 - d / stop, 0, 1)[..., None]
        a = a * a * (3 - 2 * a)  # smoothstep, softer than CSS's linear stop
        return a, np.array(color, dtype=np.float64)

    img = base
    for a, c in (glow(0.15, 0.10, 1.2, 0.9, WALL_GLOW_A), glow(0.90, 0.90, 0.9, 0.8, WALL_GLOW_B)):
        img = img * (1 - a) + c * a
    img += np.random.default_rng(seed).uniform(-0.7, 0.7, img.shape)
    return Image.fromarray(np.clip(np.round(img), 0, 255).astype(np.uint8), "RGB")


def rounded_mask(w: int, h: int, radius: float, ss: int = 4) -> Image.Image:
    big = Image.new("L", (w * ss, h * ss), 0)
    ImageDraw.Draw(big).rounded_rectangle((0, 0, w * ss - 1, h * ss - 1), radius=radius * ss, fill=255)
    return big.resize((w, h), Image.LANCZOS)


def studio_background(w: int, h: int, inner: tuple[int, int, int, int], radius: float, header: bool = False) -> Image.Image:
    """The wall with a soft shadow under the window's spot, and (square) a small brand header."""
    bg = wall(w, h).convert("RGBA")
    ix, iy, iw, ih = inner
    shadow = Image.new("RGBA", (w, h), (0, 0, 0, 0))
    ImageDraw.Draw(shadow).rounded_rectangle(
        (ix + 6, iy + 18, ix + iw - 6, iy + ih + 10), radius=radius, fill=(0, 0, 0, 150)
    )
    shadow = shadow.filter(ImageFilter.GaussianBlur(28))
    bg = Image.alpha_composite(bg, shadow)
    if header:
        size = 44
        m = mark(size)
        word = text_image("Wingsuit", font(34, 600, 110), WHITE)
        total = size + 14 + word.width
        x0 = (w - total) // 2
        cy = iy // 2
        bg.alpha_composite(m, (x0, cy - size // 2))
        bg.alpha_composite(word, (x0 + size + 14, cy - word.height // 2))
    return bg.convert("RGB")


# --- the mark ----------------------------------------------------------------------------------


def _bezier(p0, p1, p2, p3, n=96):
    pts = []
    for i in range(n + 1):
        t = i / n
        a, b, c, d = (1 - t) ** 3, 3 * (1 - t) ** 2 * t, 3 * (1 - t) * t**2, t**3
        pts.append((a * p0[0] + b * p1[0] + c * p2[0] + d * p3[0], a * p0[1] + b * p1[1] + c * p2[1] + d * p3[1]))
    return pts


def mark(size: int, ss: int = 8) -> Image.Image:
    """The glide mark: one rising stroke (#7DD3FC) and the flyer, a dot at its head (#A5B4FC).
    Geometry from Mark.swift: viewBox 32, stroke 4.2 with round caps, dot r 3.6 at (25, 7.5)."""
    s = size * ss / 32
    img = Image.new("RGBA", (size * ss, size * ss), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    # Stamp round discs densely along the centreline: a stroke with round caps and no joint seams.
    pts = [(x * s, y * s) for x, y in _bezier((4.5, 25.5), (12, 25.5), (17.5, 21), (21.5, 13.5), n=600)]
    r = 4.2 * s / 2
    for x, y in pts:
        d.ellipse((x - r, y - r, x + r, y + r), fill=MARK_STROKE + (255,))
    r = 3.6 * s
    d.ellipse((25 * s - r, 7.5 * s - r, 25 * s + r, 7.5 * s + r), fill=MARK_DOT + (255,))
    return img.resize((size, size), Image.LANCZOS)


# --- text --------------------------------------------------------------------------------------


def text_image(text: str, f: ImageFont.FreeTypeFont, color, tracking: float = 0.0) -> Image.Image:
    """`text` on a transparent image exactly as tall as the font's ascent + descent."""
    ascent, descent = f.getmetrics()
    if tracking:
        widths = [f.getlength(ch) for ch in text]
        w = int(math.ceil(sum(widths) + tracking * max(0, len(text) - 1))) + 4
    else:
        w = int(math.ceil(f.getlength(text))) + 4
    img = Image.new("RGBA", (max(w, 1), ascent + descent), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    if tracking:
        x = 0.0
        for ch, cw in zip(text, widths):
            d.text((x, 0), ch, font=f, fill=color)
            x += cw + tracking
    else:
        d.text((0, 0), text, font=f, fill=color)
    return img


def wrap(text: str, f: ImageFont.FreeTypeFont, max_w: float) -> list[str]:
    lines, cur = [], ""
    for word in text.split():
        trial = f"{cur} {word}".strip()
        if cur and f.getlength(trial) > max_w:
            lines.append(cur)
            cur = word
        else:
            cur = trial
    if cur:
        lines.append(cur)
    return lines or [""]


def caption(text: str, label: str | None, max_w: int, scale: float = 1.0) -> Image.Image:
    """The bar-text caption: a dark glass pill like Wingsuit's own, an accent dot, the label in
    small caps, then the words. Wraps to a rounded card when one line is too long."""
    s = scale
    body_f = font(40 * s, 500)
    label_f = font(21 * s, 650, 110)
    pad_x, pad_y = 30 * s, 18 * s
    dot_r = 6 * s
    label_img = text_image(label.upper(), label_f, ACCENT + (255,), tracking=1.6 * s) if label else None
    head_w = (dot_r * 2 + 12 * s + (label_img.width if label_img else 0)) if label else 0
    gap = 18 * s if label else 0
    one_line_w = pad_x * 2 + head_w + gap + body_f.getlength(text)
    ascent, descent = body_f.getmetrics()
    line_h = ascent + descent

    if one_line_w <= max_w:
        w, h = int(math.ceil(one_line_w)), int(math.ceil(line_h + pad_y * 2))
        img = _glass(w, h, radius=h / 2, scale=s)
        x = pad_x
        if label:
            _dot(img, x + dot_r, h / 2, dot_r)
            x += dot_r * 2 + 12 * s
            img.alpha_composite(label_img, (int(x), int(h / 2 - label_img.height / 2 + 1 * s)))
            x += label_img.width + gap
        body = text_image(text, body_f, WHITE + (255,))
        img.alpha_composite(body, (int(x), int(h / 2 - body.height / 2)))
        return img

    lines = wrap(text, body_f, max_w - pad_x * 2)
    label_h = (label_img.height + 10 * s) if label else 0
    content_w = max(body_f.getlength(ln) for ln in lines)
    if label:
        content_w = max(content_w, head_w)
    w = int(math.ceil(content_w + pad_x * 2))
    h = int(math.ceil(pad_y * 2 + label_h + line_h * len(lines) * 1.08))
    img = _glass(w, h, radius=26 * s, scale=s)
    y = pad_y
    if label:
        _dot(img, pad_x + dot_r, y + label_img.height / 2, dot_r)
        img.alpha_composite(label_img, (int(pad_x + dot_r * 2 + 12 * s), int(y)))
        y += label_h
    for ln in lines:
        img.alpha_composite(text_image(ln, body_f, WHITE + (255,)), (int(pad_x), int(y)))
        y += line_h * 1.08
    return img


def _glass(w: int, h: int, radius: float, scale: float) -> Image.Image:
    ss = 4
    big = Image.new("RGBA", (w * ss, h * ss), (0, 0, 0, 0))
    d = ImageDraw.Draw(big)
    d.rounded_rectangle((0, 0, w * ss - 1, h * ss - 1), radius=radius * ss, fill=INK + (224,))
    d.rounded_rectangle(
        (0, 0, w * ss - 1, h * ss - 1), radius=radius * ss, outline=(255, 255, 255, 34), width=max(1, int(1.5 * scale * ss))
    )
    return big.resize((w, h), Image.LANCZOS)


def _dot(img: Image.Image, cx: float, cy: float, r: float) -> None:
    ss = 4
    size = int(math.ceil(r * 2 * ss))
    dot = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    ImageDraw.Draw(dot).ellipse((0, 0, size - 1, size - 1), fill=SKY_START + (255,))
    dot = dot.resize((max(1, int(round(r * 2))), max(1, int(round(r * 2)))), Image.LANCZOS)
    img.alpha_composite(dot, (int(round(cx - r)), int(round(cy - r))))


# --- cards -------------------------------------------------------------------------------------

STYLES = {
    # style: (size, weight, width, color, gap above)
    "title": (128, 640, 112, WHITE, 28),
    "body": (46, 420, 100, (226, 230, 240), 26),
    "url": (42, 560, 100, ACCENT, 40),
    "small": (30, 420, 100, (170, 176, 192), 22),
}


@dataclass
class Layer:
    image: Image.Image
    x: int
    y: int
    at: float  # beats from the card's start


def card_layers(card: dict, w: int, h: int, scale: float) -> list[Layer]:
    """The card's elements, stacked and centred, each with the beat it appears on."""
    items: list[tuple[Image.Image, float, float]] = []  # image, gap above, at
    if card.get("mark", True):
        items.append((mark(int(132 * scale)), 0, float(card.get("mark_at", 0))))
    for ln in card["lines"]:
        size, weight, width, color, gap = STYLES.get(ln.get("style", "body"), STYLES["body"])
        f = font(size * scale, weight, width)
        max_w = w * 0.86
        rows = wrap(ln["text"], f, max_w)
        for k, row in enumerate(rows):
            img = text_image(row, f, color + (255,))
            items.append((img, (gap * scale) if k == 0 and items else 0, float(ln.get("at", 0))))
    total = sum(img.height + gap for img, gap, _ in items)
    y = (h - total) / 2
    layers = []
    for img, gap, at in items:
        y += gap
        layers.append(Layer(img, int(round((w - img.width) / 2)), int(round(y)), at))
        y += img.height
    return layers
