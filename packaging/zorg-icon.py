#!/usr/bin/env python3
"""Draw the ZorgDramaStudio app icon and write every file the app and its packages use.

The mark belongs to the Zorg family of apps (it sits beside Zorg Crews): a dark teal-black tile
with a soft teal glow, a bold Z in the Zorg mascot's teal, wearing the mascot's navy visor with
two yellow eyes and its two orange-tipped antennae, and faint film-strip perforations along the
top and bottom edges for the editor. The Nightly channel glows violet.
Original work for this project, drawn entirely by this script (no source artwork).

    python3 packaging/zorg-icon.py          # from the repository root; needs Pillow

Writes (same paths the FilmCraft icon used, so nothing else changes):
  assets/app-icon/filmcraft.svg, filmcraft-small.svg, filmcraft-1024.png, filmcraft-macos-512.png,
  filmcraft.icns, filmcraft.ico, the nightly variants, hicolor/<size>/apps/ai.storyteller.filmcraft.png,
  hicolor/scalable/apps/ai.storyteller.filmcraft.svg, apps/filmcraft-web/web/favicon.png
"""
import math
import os

from PIL import Image, ImageDraw, ImageFilter

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ICON = os.path.join(ROOT, "assets", "app-icon")
RADIUS = 0.2235  # corner radius / side (Apple's icon grid)

# the Zorg family palette (as the Zorg Crews icon uses it)
TILE_TOP, TILE_BOTTOM = (0x1A, 0x25, 0x2C), (0x0C, 0x13, 0x17)
TEAL_LIGHT, TEAL, TEAL_DEEP = (0x8C, 0xF6, 0xEC), (0x3A, 0xD6, 0xD2), (0x15, 0x94, 0xA6)
VISOR_TOP, VISOR_BOTTOM, VISOR_RIM = (0x2E, 0x40, 0x86), (0x16, 0x1F, 0x4C), (0x5B, 0x6C, 0xB0)
EYE, EYE_DEEP, ANTENNA = (0xFF, 0xE8, 0x4D), (0xF5, 0xB3, 0x1F), (0xFA, 0xA8, 0x3C)
MOUTH, TONGUE = (0x4A, 0x0B, 0x12), (0xF2, 0x74, 0x4A)
GLOW = {"stable": (0x2B, 0xC4, 0xB8), "nightly": (0x8B, 0x5C, 0xF6)}


def lerp(a, b, t):
    return tuple(round(x + (y - x) * t) for x, y in zip(a, b))


def gradient(size, a, b, diagonal=True):
    """A size×size gradient from `a` (top-left) to `b` (bottom-right), or top to bottom."""
    g = Image.new("RGBA", (size, size))
    px = g.load()
    for y in range(size):
        for x in range(size):
            t = (x + y) / (2 * (size - 1)) if diagonal else y / (size - 1)
            px[x, y] = lerp(a, b, t) + (255,)
    return g


def z_points(cx, cy, w, h):
    return [(cx - w / 2, cy - h / 2), (cx + w / 2, cy - h / 2), (cx - w / 2, cy + h / 2), (cx + w / 2, cy + h / 2)]


def tile(size, channel="stable", inset=0.0):
    """The icon at `size` px; `inset` leaves a transparent margin (macOS Dock grid)."""
    ss = 4  # supersample for smooth edges
    n = size * ss
    m = round(n * inset)
    side = n - 2 * m
    img = Image.new("RGBA", (n, n), (0, 0, 0, 0))

    # the tile: dark, lit from behind the mark
    base = gradient(side, TILE_TOP, TILE_BOTTOM, diagonal=False)
    glow = Image.new("L", (side, side), 0)
    ImageDraw.Draw(glow).ellipse((side * 0.16, side * 0.16, side * 0.84, side * 0.84), fill=255)
    glow = glow.filter(ImageFilter.GaussianBlur(side * 0.16))
    base = Image.composite(Image.new("RGBA", (side, side), GLOW[channel] + (255,)), base, glow.point(lambda v: int(v * 0.30)))
    mask = Image.new("L", (side, side), 0)
    ImageDraw.Draw(mask).rounded_rectangle((0, 0, side - 1, side - 1), radius=side * RADIUS, fill=255)
    img.paste(base, (m, m), mask)
    d = ImageDraw.Draw(img, "RGBA")
    # a hairline rim, as on the Crews tile
    d.rounded_rectangle((m, m, m + side - 1, m + side - 1), radius=side * RADIUS, outline=(255, 255, 255, 22), width=max(1, round(side * 0.004)))

    # film-strip perforations, top and bottom, clear of the rounded corners: punched out of the
    # tile (dark, with a faint lit lower lip); left out at small sizes, where they would be noise
    detail = size >= 64
    holes = 6 if detail else 0
    span0, span1 = side * 0.22, side * 0.78
    hw, hh = side * 0.044, side * 0.03
    gap = ((span1 - span0) - holes * hw) / (holes - 1)
    for row_y in (m + side * 0.065, m + side - side * 0.065 - hh):
        for i in range(holes):
            x = m + span0 + i * (hw + gap)
            d.rounded_rectangle((x, row_y + hh * 0.12, x + hw, row_y + hh * 1.12), radius=hh * 0.4, fill=GLOW[channel] + (34,))
            d.rounded_rectangle((x, row_y, x + hw, row_y + hh), radius=hh * 0.4, fill=(2, 6, 8, 215))

    cx, cy = n / 2, n / 2 + side * 0.035
    zw, zh = side * 0.46, side * 0.42
    stroke = side * 0.118
    pts = z_points(cx, cy, zw, zh)
    top_y = cy - zh / 2

    # antennae: from the Z's top bar, curving out, with orange tips
    ant = Image.new("RGBA", (n, n), (0, 0, 0, 0))
    ad = ImageDraw.Draw(ant)
    tips = []
    for sgn in (-1, 1):
        x0 = cx + sgn * zw * 0.22
        pts_a = []
        for k in range(21):
            t = k / 20
            x = x0 + sgn * side * 0.075 * t + sgn * side * 0.02 * math.sin(t * math.pi)
            y = top_y - side * 0.16 * t
            pts_a.append((x, y))
        ad.line(pts_a, fill=TEAL + (255,), width=round(side * 0.024), joint="curve")
        tips.append(pts_a[-1])
    img = Image.alpha_composite(img, ant)
    d = ImageDraw.Draw(img, "RGBA")
    for tx, ty in tips:
        r = side * 0.038
        d.ellipse((tx - r, ty - r, tx + r, ty + r), fill=ANTENNA + (255,))
        d.ellipse((tx - r * 0.45, ty - r * 0.6, tx - r * 0.05, ty - r * 0.2), fill=(255, 236, 190, 200))

    # the Z: a soft shadow, then the mascot's teal, lit from the top left
    shape = Image.new("L", (n, n), 0)
    sd = ImageDraw.Draw(shape)
    sd.line(pts, fill=255, width=round(stroke), joint="curve")
    r = stroke / 2
    for x, y in (pts[0], pts[3]):
        sd.ellipse((x - r, y - r, x + r, y + r), fill=255)
    for x, y in (pts[1], pts[2]):
        sd.ellipse((x - r * 0.98, y - r * 0.98, x + r * 0.98, y + r * 0.98), fill=255)
    shadow = Image.new("RGBA", (n, n), (2, 8, 12, 0))
    shadow.putalpha(shape.filter(ImageFilter.GaussianBlur(side * 0.025)).point(lambda v: int(v * 0.75)))
    img = Image.alpha_composite(img, shadow.transform(shadow.size, Image.AFFINE, (1, 0, 0, 0, 1, -side * 0.022)))
    body = gradient(n, TEAL_LIGHT, TEAL_DEEP)
    img.paste(body, (0, 0), shape)
    # a soft sheen on the upper edge of the strokes, and a darker underside: rounded, like the mascot
    up = shape.transform(shape.size, Image.AFFINE, (1, 0, 0, 0, 1, stroke * 0.16))
    sheen = Image.composite(shape, Image.new("L", (n, n), 0), Image.eval(up, lambda v: 255 - v)).filter(ImageFilter.GaussianBlur(stroke * 0.12))
    img = Image.composite(Image.new("RGBA", (n, n), (255, 255, 255, 255)), img, Image.eval(sheen, lambda v: int(v * 0.35)))
    down = shape.transform(shape.size, Image.AFFINE, (1, 0, 0, 0, 1, -stroke * 0.18))
    under = Image.composite(shape, Image.new("L", (n, n), 0), Image.eval(down, lambda v: 255 - v)).filter(ImageFilter.GaussianBlur(stroke * 0.14))
    img = Image.composite(Image.new("RGBA", (n, n), TEAL_DEEP + (255,)), img, Image.eval(under, lambda v: int(v * 0.55)))
    d = ImageDraw.Draw(img, "RGBA")

    # the visor across the diagonal, with two yellow eyes
    vw, vh = side * 0.52, side * 0.16
    vbox = (cx - vw / 2, cy - vh / 2, cx + vw / 2, cy + vh / 2)
    vshadow = Image.new("L", (n, n), 0)
    ImageDraw.Draw(vshadow).rounded_rectangle((vbox[0], vbox[1] + side * 0.018, vbox[2], vbox[3] + side * 0.018), radius=vh / 2, fill=150)
    vshadow = vshadow.filter(ImageFilter.GaussianBlur(side * 0.018))
    img = Image.composite(Image.new("RGBA", (n, n), (0, 6, 10, 255)), img, vshadow)
    vmask = Image.new("L", (n, n), 0)
    ImageDraw.Draw(vmask).rounded_rectangle(vbox, radius=vh / 2, fill=255)
    visor = gradient(n, VISOR_TOP, VISOR_BOTTOM, diagonal=False)
    img.paste(visor, (0, 0), vmask)
    d = ImageDraw.Draw(img, "RGBA")
    d.rounded_rectangle(vbox, radius=vh / 2, outline=VISOR_RIM + (255,), width=round(side * 0.012))
    # glass shine
    shine = Image.new("L", (n, n), 0)
    ImageDraw.Draw(shine).rounded_rectangle((vbox[0] + vh * 0.4, vbox[1] + vh * 0.14, vbox[0] + vw * 0.42, vbox[1] + vh * 0.3), radius=vh * 0.08, fill=70)
    shine = shine.filter(ImageFilter.GaussianBlur(side * 0.006))
    img = Image.composite(Image.new("RGBA", (n, n), (255, 255, 255, 255)), img, shine)
    d = ImageDraw.Draw(img, "RGBA")
    for ex in (cx - vw * 0.2, cx + vw * 0.2):
        ew, eh = vh * 0.62, vh * 0.72
        eb = (ex - ew / 2, cy - eh / 2, ex + ew / 2, cy + eh / 2)
        d.ellipse(eb, fill=EYE + (255,))
        # a warm lower half, as on the mascot's eyes
        lower = Image.new("L", (n, n), 0)
        ImageDraw.Draw(lower).ellipse((eb[0], eb[1] + eh * 0.5, eb[2], eb[3] + eh * 0.2), fill=90)
        lower = Image.composite(lower, Image.new("L", (n, n), 0), Image.eval(Image.new("L", (n, n), 0), lambda v: v))
        emask = Image.new("L", (n, n), 0)
        ImageDraw.Draw(emask).ellipse(eb, fill=255)
        img = Image.composite(Image.new("RGBA", (n, n), EYE_DEEP + (255,)), img, Image.composite(lower.filter(ImageFilter.GaussianBlur(eh * 0.12)), Image.new("L", (n, n), 0), emask))
        d = ImageDraw.Draw(img, "RGBA")
        pr = ew * 0.24
        px, py = ex + ew * 0.1, cy - eh * 0.02
        d.ellipse((px - pr, py - pr, px + pr, py + pr), fill=(0x2A, 0x1C, 0x05, 255))
        hr = ew * 0.13
        d.ellipse((px - pr * 0.15 - hr, py - pr * 0.55 - hr, px - pr * 0.15 + hr, py - pr * 0.55 + hr), fill=(255, 255, 255, 250))
    # the open smile, just under the visor on the diagonal (a half ellipse: flat top, round bottom)
    if detail:
        mw, mh = side * 0.13, side * 0.12
        mx, my = cx + side * 0.008, cy + vh / 2 + side * 0.018
        mb = (mx - mw / 2, my - mh / 2, mx + mw / 2, my + mh / 2)
        d.chord(mb, 0, 180, fill=MOUTH + (255,))
        d.chord((mb[0] + mw * 0.24, my + mh * 0.12, mb[2] - mw * 0.24, mb[3] - mh * 0.02), 0, 180, fill=TONGUE + (255,))
    return img.resize((size, size), Image.LANCZOS)


def svg(channel="stable", light=False):
    """The same mark as a vector (512 grid). `light` leaves out the soft effects (small sizes)."""
    g = "#%02x%02x%02x" % GLOW[channel]
    hex_ = lambda c: "#%02x%02x%02x" % c  # noqa: E731
    holes = "".join(
        f'<rect x="{112.6 + i * 54.2:.1f}" y="{y}" width="22.5" height="15.4" rx="6" fill="#020608" fill-opacity=".85"/>'
        for y in (33.3, 463.3)
        for i in range(6)
    )
    smile = "" if light else f'<path d="M227 321H293A33 30 0 0 1 227 321Z" fill="{hex_(MOUTH)}"/><path d="M243 329H277A17 17 0 0 1 243 329Z" fill="{hex_(TONGUE)}"/>'

    glow = "" if light else f'<circle cx="256" cy="245" r="190" fill="url(#glow)"/>'
    shadow = "" if light else '<path d="M138 172H374L138 387H374" fill="none" stroke="#020a0e" stroke-opacity=".55" stroke-width="60" stroke-linejoin="round" stroke-linecap="round" transform="translate(0 11)"/>'
    return (
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 512 512">'
        "<defs>"
        f'<linearGradient id="tile" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="{hex_(TILE_TOP)}"/><stop offset="1" stop-color="{hex_(TILE_BOTTOM)}"/></linearGradient>'
        f'<radialGradient id="glow"><stop offset="0" stop-color="{g}" stop-opacity=".45"/><stop offset="1" stop-color="{g}" stop-opacity="0"/></radialGradient>'
        f'<linearGradient id="teal" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="{hex_(TEAL_LIGHT)}"/><stop offset="1" stop-color="{hex_(TEAL_DEEP)}"/></linearGradient>'
        f'<linearGradient id="visor" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="{hex_(VISOR_TOP)}"/><stop offset="1" stop-color="{hex_(VISOR_BOTTOM)}"/></linearGradient>'
        "</defs>"
        '<rect width="512" height="512" rx="114" fill="url(#tile)"/>'
        f"{glow}{holes}"
        f'<path d="M206 172C202 140 196 116 190 92M306 172C310 140 316 116 322 92" fill="none" stroke="{hex_(TEAL)}" stroke-width="12" stroke-linecap="round"/>'
        f'<circle cx="189" cy="90" r="19" fill="{hex_(ANTENNA)}"/><circle cx="323" cy="90" r="19" fill="{hex_(ANTENNA)}"/>'
        f"{shadow}"
        '<path d="M138 172H374L138 387H374" fill="none" stroke="url(#teal)" stroke-width="60" stroke-linejoin="round" stroke-linecap="round"/>'
        f'<rect x="123" y="239" width="266" height="82" rx="41" fill="url(#visor)" stroke="{hex_(VISOR_RIM)}" stroke-width="6"/>'
        f'<ellipse cx="203" cy="281" rx="19" ry="23" fill="{hex_(EYE)}"/><ellipse cx="309" cy="281" rx="19" ry="23" fill="{hex_(EYE)}"/>'
        '<circle cx="207" cy="277" r="8" fill="#2a1c05"/><circle cx="313" cy="277" r="8" fill="#2a1c05"/>'
        '<circle cx="204" cy="273" r="3.5" fill="#fff"/><circle cx="310" cy="273" r="3.5" fill="#fff"/>'
        f"{smile}"
        "</svg>\n"
    )


def main():
    os.makedirs(ICON, exist_ok=True)
    master = tile(1024)
    master.save(os.path.join(ICON, "filmcraft-1024.png"))
    tile(512, inset=0.1).save(os.path.join(ICON, "filmcraft-macos-512.png"))
    night = tile(1024, "nightly")
    night.save(os.path.join(ICON, "filmcraft-nightly-1024.png"))
    tile(512, "nightly", inset=0.1).save(os.path.join(ICON, "filmcraft-nightly-macos-512.png"))
    tile(256, "nightly").save(os.path.join(ICON, "filmcraft-nightly.png"))
    for s in (16, 24, 32, 48, 64, 128, 256, 512):
        d = os.path.join(ICON, "hicolor", f"{s}x{s}", "apps")
        os.makedirs(d, exist_ok=True)
        tile(s).save(os.path.join(d, "ai.storyteller.filmcraft.png"))
    sizes = [(s, s) for s in (16, 24, 32, 48, 64, 128, 256)]
    master.save(os.path.join(ICON, "filmcraft.ico"), sizes=sizes)
    night.save(os.path.join(ICON, "filmcraft-nightly.ico"), sizes=sizes)
    tile(1024, inset=0.1).save(os.path.join(ICON, "filmcraft.icns"))
    tile(1024, "nightly", inset=0.1).save(os.path.join(ICON, "filmcraft-nightly.icns"))
    for name, light in (("filmcraft.svg", False), ("filmcraft-small.svg", True)):
        open(os.path.join(ICON, name), "w").write(svg(light=light))
    sc = os.path.join(ICON, "hicolor", "scalable", "apps")
    os.makedirs(sc, exist_ok=True)
    open(os.path.join(sc, "ai.storyteller.filmcraft.svg"), "w").write(svg())
    fav = os.path.join(ROOT, "apps", "filmcraft-web", "web", "favicon.png")
    if os.path.isdir(os.path.dirname(fav)):
        tile(64).save(fav)
    print("icons written to", ICON)


if __name__ == "__main__":
    main()
