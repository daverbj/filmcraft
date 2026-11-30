#!/usr/bin/env python3
"""Draw the ZorgDramaStudio app icon and write every file the app and its packages use.

The mark: a rounded tile with a teal-to-violet diagonal gradient (Zorg teal #2DD4BF to violet
#8B5CF6), faint film-strip perforations along its top and bottom edges, and a bold white Z.
Original work for this project, drawn entirely by this script (no source artwork).

    python3 packaging/zorg-icon.py          # from the repository root; needs Pillow

Writes (same paths the FilmCraft icon used, so nothing else changes):
  assets/app-icon/filmcraft.svg, filmcraft-small.svg, filmcraft-1024.png, filmcraft-macos-512.png,
  filmcraft.icns, filmcraft.ico, the nightly variants, hicolor/<size>/apps/ai.storyteller.filmcraft.png,
  hicolor/scalable/apps/ai.storyteller.filmcraft.svg, apps/filmcraft-web/web/favicon.png
"""
import os
from PIL import Image, ImageDraw, ImageFilter

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ICON = os.path.join(ROOT, "assets", "app-icon")
TEAL, VIOLET = (0x2D, 0xD4, 0xBF), (0x8B, 0x5C, 0xF6)
NIGHT_A, NIGHT_B = (0x13, 0x4E, 0x4A), (0x3C, 0x2A, 0x63)  # deeper field for the Nightly channel
RADIUS = 0.2235  # corner radius / side (Apple's icon grid)


def lerp(a, b, t):
    return tuple(round(x + (y - x) * t) for x, y in zip(a, b))


def tile(size, a, b, inset=0.0):
    """The icon at `size` px; `inset` leaves a transparent margin (macOS Dock grid)."""
    ss = 4  # supersample for smooth edges
    n = size * ss
    m = round(n * inset)
    side = n - 2 * m
    img = Image.new("RGBA", (n, n), (0, 0, 0, 0))
    # diagonal gradient
    grad = Image.new("RGBA", (side, side))
    px = grad.load()
    for y in range(side):
        for x in range(side):
            t = (x + y) / (2 * (side - 1))
            px[x, y] = lerp(a, b, t) + (255,)
    # soft highlight, top left
    glow = Image.new("L", (side, side), 0)
    ImageDraw.Draw(glow).ellipse((-side * 0.25, -side * 0.35, side * 0.75, side * 0.55), fill=70)
    glow = glow.filter(ImageFilter.GaussianBlur(side * 0.12))
    grad = Image.composite(Image.new("RGBA", (side, side), (255, 255, 255, 255)), grad, glow)
    mask = Image.new("L", (side, side), 0)
    ImageDraw.Draw(mask).rounded_rectangle((0, 0, side - 1, side - 1), radius=side * RADIUS, fill=255)
    img.paste(grad, (m, m), mask)
    d = ImageDraw.Draw(img, "RGBA")
    # film-strip perforations, top and bottom
    # kept inside the straight edge, clear of the rounded corners
    holes = 6
    span0, span1 = side * 0.2, side * 0.8
    hw, hh = side * 0.058, side * 0.042
    gap = ((span1 - span0) - holes * hw) / (holes - 1)
    for row_y in (m + side * 0.07, m + side - side * 0.07 - hh):
        for i in range(holes):
            x = m + span0 + i * (hw + gap)
            d.rounded_rectangle((x, row_y, x + hw, row_y + hh), radius=hh * 0.4, fill=(8, 14, 30, 80))
    # the Z
    cx, cy = n / 2, n / 2
    w, h = side * 0.46, side * 0.42
    stroke = side * 0.105
    pts = [(cx - w / 2, cy - h / 2), (cx + w / 2, cy - h / 2), (cx - w / 2, cy + h / 2), (cx + w / 2, cy + h / 2)]
    shadow = Image.new("RGBA", (n, n), (0, 0, 0, 0))
    ImageDraw.Draw(shadow).line([(x, y + side * 0.02) for x, y in pts], fill=(10, 20, 40, 90), width=round(stroke), joint="curve")
    shadow = shadow.filter(ImageFilter.GaussianBlur(side * 0.02))
    img = Image.alpha_composite(img, shadow)
    d = ImageDraw.Draw(img, "RGBA")
    d.line(pts, fill=(255, 255, 255, 255), width=round(stroke), joint="curve")
    r = stroke / 2
    for x, y in (pts[0], pts[3]):
        d.ellipse((x - r, y - r, x + r, y + r), fill=(255, 255, 255, 255))
    return img.resize((size, size), Image.LANCZOS)


def svg(a, b, light=False):
    ha = "#%02x%02x%02x" % a
    hb = "#%02x%02x%02x" % b
    holes = "".join(
        f'<rect x="{102.4 + i * 56.1:.1f}" y="{y}" width="29.7" height="21.5" rx="8.6" fill="#081e1e" fill-opacity=".31"/>'
        for y in (35.8, 454.7)
        for i in range(6)
    )
    shadow = "" if light else '<path d="M138.2 150.5H373.8L138.2 365.5H373.8" fill="none" stroke="#0a1428" stroke-opacity=".35" stroke-width="54" stroke-linejoin="round" stroke-linecap="round" transform="translate(0 10)"/>'
    return (
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 512 512">'
        f'<defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="{ha}"/><stop offset="1" stop-color="{hb}"/></linearGradient></defs>'
        '<rect width="512" height="512" rx="114" fill="url(#g)"/>'
        f"{holes}{shadow}"
        '<path d="M138.2 150.5H373.8L138.2 365.5H373.8" fill="none" stroke="#fff" stroke-width="54" stroke-linejoin="round" stroke-linecap="round"/>'
        "</svg>\n"
    )


def main():
    os.makedirs(ICON, exist_ok=True)
    master = tile(1024, TEAL, VIOLET)
    master.save(os.path.join(ICON, "filmcraft-1024.png"))
    tile(512, TEAL, VIOLET, inset=0.1).save(os.path.join(ICON, "filmcraft-macos-512.png"))
    night = tile(1024, NIGHT_A, NIGHT_B)
    night.save(os.path.join(ICON, "filmcraft-nightly-1024.png"))
    tile(512, NIGHT_A, NIGHT_B, inset=0.1).save(os.path.join(ICON, "filmcraft-nightly-macos-512.png"))
    tile(256, NIGHT_A, NIGHT_B).save(os.path.join(ICON, "filmcraft-nightly.png"))
    for s in (16, 24, 32, 48, 64, 128, 256, 512):
        d = os.path.join(ICON, "hicolor", f"{s}x{s}", "apps")
        os.makedirs(d, exist_ok=True)
        tile(s, TEAL, VIOLET).save(os.path.join(d, "ai.storyteller.filmcraft.png"))
    sizes = [(s, s) for s in (16, 24, 32, 48, 64, 128, 256)]
    master.save(os.path.join(ICON, "filmcraft.ico"), sizes=sizes)
    night.save(os.path.join(ICON, "filmcraft-nightly.ico"), sizes=sizes)
    tile(1024, TEAL, VIOLET, inset=0.1).save(os.path.join(ICON, "filmcraft.icns"))
    tile(1024, NIGHT_A, NIGHT_B, inset=0.1).save(os.path.join(ICON, "filmcraft-nightly.icns"))
    for name, light in (("filmcraft.svg", False), ("filmcraft-small.svg", True)):
        open(os.path.join(ICON, name), "w").write(svg(TEAL, VIOLET, light))
    sc = os.path.join(ICON, "hicolor", "scalable", "apps")
    os.makedirs(sc, exist_ok=True)
    open(os.path.join(sc, "ai.storyteller.filmcraft.svg"), "w").write(svg(TEAL, VIOLET))
    fav = os.path.join(ROOT, "apps", "filmcraft-web", "web", "favicon.png")
    if os.path.isdir(os.path.dirname(fav)):
        tile(64, TEAL, VIOLET).save(fav)
    print("icons written to", ICON)


if __name__ == "__main__":
    main()
