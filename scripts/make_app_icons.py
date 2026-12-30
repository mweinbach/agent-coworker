#!/usr/bin/env python3
"""Draws the Cowork logo, "Shared desk", and writes every icon file made from it.

The logo is a desk seen from above, with a person on one side and the agent on the other. The shapes are defined once,
below. Run `python3 scripts/make_app_icons.py` from anywhere after changing them. It needs Pillow 12 or later.

These copies are drawn in code, so change them by hand:
  blood/native_shell/src/c/mark.h               tray icon of the Blood desktop
  crates/cowork-desktop/src/native/tray.rs      tray icon of the Rust desktop
  crates/cowork-desktop/src/views/chat/icons.rs logo inside the Rust desktop

The background of the Android icon is a color in two files, also changed by hand:
  apps/mobile/app.json                                         adaptiveIcon.backgroundColor
  apps/mobile/android/app/src/main/res/values/colors.xml       iconBackground
"""

import json
import struct
from io import BytesIO
from pathlib import Path
from typing import NamedTuple

from PIL import Image, ImageChops, ImageDraw

ROOT = Path(__file__).resolve().parent.parent
LOGO = ROOT / "assets/logo"
DESKTOP = ROOT / "crates/cowork-desktop/packaging/icons"
MOBILE = ROOT / "apps/mobile/assets"
IOS = ROOT / "apps/mobile/ios/CoworkMobile/Images.xcassets"
ANDROID = ROOT / "apps/mobile/android/app/src/main/res"

ESPRESSO, SAND = "#1f1913", "#f6ece0"
CREAM, COFFEE = "#faf6ef", "#2f2318"
# Each half circle has a tone for each ground. All the shapes keep a contrast of 3 to 1 or more with it.
TEAL, TAN = "#3a8c9b", "#e0a070"
DEEP_TEAL, COPPER = "#17616f", "#c8783c"


class Mark(NamedTuple):
    """The three shapes on a square of `side`: a half circle over the left of a bar, and one under its right."""

    side: float
    left: float
    right: float
    radius: float
    top: float  # the flat edge of the upper half circle
    bar: tuple[float, float]
    corner: float
    bottom: float  # the flat edge of the lower half circle


FULL = Mark(1024, 192, 832, 162, 406, (440, 584), 36, 618)
# For 32 pixels and less. The gaps and the edges of the bar fall on whole pixels.
SMALL = Mark(16, 2.3125, 13.6875, 2.8125, 6, (7, 9), 0.5, 10)
# The same with room around the background, as on macOS.
SNUG = Mark(16, 3, 13, 2.5, 6, (7, 9), 0.5, 10)


class Look(NamedTuple):
    """Colors of the background, the person, the desk between them, and the agent."""

    ground: str | None
    person: str
    desk: str
    agent: str


# Espresso is the main one. Cream is for the places that show a separate icon in light mode.
DARK = Look(ESPRESSO, TEAL, SAND, TAN)
LIGHT = Look(CREAM, DEEP_TEAL, COFFEE, COPPER)
ON_DARK = DARK._replace(ground=None)
WHITE = Look(None, "#ffffff", "#ffffff", "#ffffff")
TINTED = Look("#000000", "#909090", "#ffffff", "#b8b8b8")


def draw(size: int, look: Look, *, scale: float = 1, inset: float = 0, corner: float = 0.2266) -> Image.Image:
    """One icon. `scale` sizes the mark, `inset` leaves room around the background, both as a part of the side.

    `corner` is the radius of the background as a part of its own side: 0 for a square, 0.5 for a circle.
    """
    small = size <= 32 and scale == 1
    mark = FULL if not small else SNUG if inset else SMALL
    over = max(4, min(16, 8192 // size))
    side = size * over

    def mask(paint) -> Image.Image:
        image = Image.new("L", (side, side))
        paint(ImageDraw.Draw(image))
        return image.resize((size, size), Image.Resampling.BOX)

    # On the small grid the mark keeps its size while the background shrinks, so it stays on whole pixels.
    grow = scale * (1 if small else 1 - 2 * inset)

    def at(value: float) -> float:
        return ((value / mark.side - 0.5) * grow + 0.5) * side

    def half(d: ImageDraw.ImageDraw, x: float, y: float, start: int) -> None:
        r = mark.radius
        d.pieslice((at(x - r), at(y - r), at(x + r) - 1, at(y + r) - 1), start, start + 180, fill=255)

    def desk(d: ImageDraw.ImageDraw) -> None:
        box = (at(mark.left), at(mark.bar[0]), at(mark.right) - 1, at(mark.bar[1]) - 1)
        d.rounded_rectangle(box, mark.corner / mark.side * grow * side, fill=255)

    def ground(d: ImageDraw.ImageDraw) -> None:
        edge = inset * side
        d.rounded_rectangle((edge, edge, side - edge - 1, side - edge - 1), corner * (side - 2 * edge), fill=255)

    base = look.ground or look.person
    image = Image.new("RGBA", (size, size), base)
    image.putalpha(mask(ground) if look.ground else 0)
    parts = [
        (look.person, mask(lambda d: half(d, mark.left + mark.radius, mark.top, 180))),
        (look.desk, mask(desk)),
        (look.agent, mask(lambda d: half(d, mark.right - mark.radius, mark.bottom, 0))),
    ]
    for ink, shape in parts:
        if look.ground:
            alpha = image.getchannel("A")
            image.paste(ink, (0, 0), shape)
            image.putalpha(ImageChops.lighter(alpha, shape))
        else:
            # The shapes don't touch, so each pixel takes the ink of the one that covers it.
            alpha = ImageChops.lighter(image.getchannel("A"), shape)
            image.paste(ink, (0, 0), shape.point(lambda a: 255 if a else 0))
            image.putalpha(alpha)
    return image


def svg(look: Look) -> str:
    m = FULL
    r, width = m.radius, m.right - m.left
    ground = f'  <rect width="{m.side}" height="{m.side}" rx="232" fill="{look.ground}"/>\n' if look.ground else ""
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {m.side} {m.side}">\n'
        "  <title>Cowork</title>\n"
        f"{ground}"
        f'  <path d="M{m.left} {m.top}a{r} {r} 0 0 1 {2 * r} 0z" fill="{look.person}"/>\n'
        f'  <rect x="{m.left}" y="{m.bar[0]}" width="{width}" height="{m.bar[1] - m.bar[0]}" rx="{m.corner}"'
        f' fill="{look.desk}"/>\n'
        f'  <path d="M{m.right - 2 * r} {m.bottom}a{r} {r} 0 0 0 {2 * r} 0z" fill="{look.agent}"/>\n'
        "</svg>\n"
    )


def png(image: Image.Image) -> bytes:
    out = BytesIO()
    image.save(out, "PNG", optimize=True)
    return out.getvalue()


def write(path: Path, image: Image.Image) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    if path.suffix == ".webp":
        image.save(path, "WEBP", lossless=True)
    else:
        path.write_bytes(png(image))


def mac(size: int) -> Image.Image:
    # macOS leaves this much air around the icons in the Dock.
    return draw(size, DARK, inset=1 / 16 if size <= 32 else 100 / 1024)


def icns() -> bytes:
    kinds = {
        "icp4": 16, "icp5": 32, "ic07": 128, "ic08": 256, "ic09": 512,
        "ic11": 32, "ic12": 64, "ic13": 256, "ic14": 512, "ic10": 1024,
    }  # fmt: skip
    chunks = b""
    for kind, size in kinds.items():
        data = png(mac(size))
        chunks += kind.encode() + struct.pack(">I", len(data) + 8) + data
    return b"icns" + struct.pack(">I", len(chunks) + 8) + chunks


def ico() -> bytes:
    sizes = [16, 24, 32, 48, 64, 128, 256]
    pictures = [png(draw(size, DARK)) for size in sizes]
    head, at = struct.pack("<HHH", 0, 1, len(sizes)), 6 + 16 * len(sizes)
    for size, data in zip(sizes, pictures):
        head += struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(data), at)
        at += len(data)
    return head + b"".join(pictures)


def apple(look: Look) -> dict[str, dict[str, str]]:
    """The colors as the fills of an Icon Composer document."""

    def fill(color: str | None) -> dict[str, str]:
        parts = [int((color or "#000000")[i : i + 2], 16) / 255 for i in (1, 3, 5)]
        return {"solid": "srgb:" + ",".join(f"{part:.5f}" for part in (*parts, 1))}

    return {name: fill(getattr(look, name)) for name in Look._fields}


def icon_composer() -> None:
    """The icon of macOS 26 and later in Apple's own format, which follows the light and dark icon style of the system.

    `scripts/compile_mac_icon.sh` turns it into the Assets.car that goes into the app.
    """
    folder = DESKTOP / "AppIcon.icon"
    m = FULL
    r = m.radius
    shapes = {
        "person": f'<path d="M{m.left} {m.top}a{r} {r} 0 0 1 {2 * r} 0z"/>',
        "desk": f'<rect x="{m.left}" y="{m.bar[0]}" width="{m.right - m.left}" height="{m.bar[1] - m.bar[0]}"'
        f' rx="{m.corner}"/>',
        "agent": f'<path d="M{m.right - 2 * r} {m.bottom}a{r} {r} 0 0 0 {2 * r} 0z"/>',
    }
    light, dark = apple(LIGHT), apple(DARK)
    # The clear and tinted styles keep only how bright a part is, on dark ground, where the dark desk would vanish.
    tinted = {"person": 0.62, "desk": 1.0, "agent": 0.78}

    def fills(name: str) -> list[dict[str, object]]:
        found: list[dict[str, object]] = [{"value": light[name]}, {"appearance": "dark", "value": dark[name]}]
        if name in tinted:
            found.append({"appearance": "tinted", "value": {"solid": f"extended-gray:{tinted[name]:.5f},1.00000"}})
        return found

    (folder / "Assets").mkdir(parents=True, exist_ok=True)
    layers = []
    for name, shape in shapes.items():
        (folder / f"Assets/{name}.svg").write_text(
            f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {m.side} {m.side}" width="{m.side}"'
            f' height="{m.side}">{shape}</svg>\n'
        )
        layers.append({"fill-specializations": fills(name), "glass": True, "image-name": f"{name}.svg", "name": name})
    document = {
        "fill-specializations": fills("ground"),
        "groups": [
            {
                "layers": layers,
                "shadow": {"kind": "neutral", "opacity": 0.5},
                "translucency": {"enabled": False, "value": 0.5},
            }
        ],
        "supported-platforms": {"squares": ["macOS"]},
    }
    (folder / "icon.json").write_text(json.dumps(document, indent=2) + "\n")


def desktop() -> None:
    write(DESKTOP / "icon.png", draw(1024, DARK))
    (DESKTOP / "icon.icns").write_bytes(icns())
    (DESKTOP / "icon.ico").write_bytes(ico())
    icon_composer()


def ios() -> None:
    # The system rounds the corners and refuses transparency.
    looks = {"icon": ("", LIGHT, None), "icon-dark": ("-Dark", DARK, "dark"), "icon-tinted": ("-Tinted", TINTED, "tinted")}
    images = []
    for name, (part, look, value) in looks.items():
        picture = draw(1024, look, corner=0).convert("RGB")
        file = f"App-Icon{part}-1024x1024@1x.png"
        write(MOBILE / f"{name}.png", picture)
        write(IOS / "AppIcon.appiconset" / file, picture)
        entry = {"filename": file, "idiom": "universal", "platform": "ios", "size": "1024x1024"}
        if value:
            entry["appearances"] = [{"appearance": "luminosity", "value": value}]
        images.append(entry)
    contents = {"images": images, "info": {"version": 1, "author": "expo"}}
    (IOS / "AppIcon.appiconset/Contents.json").write_text(json.dumps(contents, indent=2) + "\n")
    for times in (1, 2, 3):
        name = "image.png" if times == 1 else f"image@{times}x.png"
        write(IOS / "SplashScreenLogo.imageset" / name, draw(100 * times, ON_DARK, scale=SPLASH))


SPLASH = 1.4
# Android cuts the outer third off an adaptive icon, in a shape that each phone chooses.
SAFE = 0.8


def android() -> None:
    write(MOBILE / "adaptive-icon.png", draw(1024, ON_DARK, scale=SAFE))
    write(MOBILE / "adaptive-icon-mono.png", draw(1024, WHITE, scale=SAFE))
    write(MOBILE / "splash-icon.png", draw(1024, ON_DARK, scale=SPLASH))
    for name, times in {"mdpi": 1, "hdpi": 1.5, "xhdpi": 2, "xxhdpi": 3, "xxxhdpi": 4}.items():
        folder, old, new = ANDROID / f"mipmap-{name}", int(48 * times), int(108 * times)
        write(folder / "ic_launcher.webp", draw(old, DARK))
        write(folder / "ic_launcher_round.webp", draw(old, DARK, scale=0.86, corner=0.5))
        write(folder / "ic_launcher_foreground.webp", draw(new, ON_DARK, scale=SAFE))
        write(folder / "ic_launcher_monochrome.webp", draw(new, WHITE, scale=SAFE))
        # The logo is 100 dp of the 288 dp that Android gives it.
        side = int(288 * times)
        splash = Image.new("RGBA", (side, side))
        logo = draw(int(100 * times), ON_DARK, scale=SPLASH)
        splash.paste(logo, ((side - logo.width) // 2,) * 2)
        write(ANDROID / f"drawable-{name}/splashscreen_logo.png", splash)


def main() -> None:
    LOGO.mkdir(parents=True, exist_ok=True)
    (LOGO / "logo.svg").write_text(svg(DARK))
    (LOGO / "logo-light.svg").write_text(svg(LIGHT))
    (LOGO / "logo-one-color.svg").write_text(svg(Look(None, *["currentColor"] * 3)))
    desktop()
    ios()
    android()


if __name__ == "__main__":
    main()
