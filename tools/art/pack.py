# Confluence art: turns render.py's PNG masters into the app's WebP files, and
# makes the contact sheet they are judged by. Needs Pillow (not Blender).
#
#   python tools/art/pack.py [--src target/art] [--sheet-only] [--keys a b]
import argparse
import io
import math
from pathlib import Path

from PIL import Image, ImageDraw

ROOT = Path(__file__).resolve().parent.parent.parent
OUT = ROOT / "crates/confluence-app/assets/art"
SIZE = (512, 320)
LIMIT = 40_000


def vignette():
    """1 over the centre square, falling away toward the sides and corners, so
    that a picture melts into the app's dark background."""

    def fall(v, start, end):
        t = min(1.0, max(0.0, (v - start) / (end - start)))
        return 1 - t * t * (3 - 2 * t)

    w, h = SIZE
    m = Image.new("L", SIZE)
    m.putdata(
        [
            round(255 * fall(abs(dx), 0.6, 1.08) * fall(abs(dy), 0.82, 1.25) * fall(math.hypot(dx, dy), 0.95, 1.4))
            for dy in ((y + 0.5) / h * 2 - 1 for y in range(h))
            for dx in ((x + 0.5) / w * 2 - 1 for x in range(w))
        ]
    )
    return m


def master(path, mask):
    im = Image.open(path).convert("RGB")
    im = im.resize(SIZE, Image.LANCZOS) if im.size != SIZE else im
    return Image.composite(im, Image.new("RGB", SIZE, (13, 15, 19)), mask)


def encode(im):
    for q in range(88, 60, -3):
        b = io.BytesIO()
        im.save(b, "WEBP", quality=q, method=6)
        if b.tell() <= LIMIT:
            break
    return b.getvalue()


def sheet(ims, path):
    """All of them at 160x100, then the centre square at 64x64."""
    cols, pad = 7, 10
    rows = -(-len(ims) // cols)
    per = 1190 // 74
    small = -(-len(ims) // per)
    im = Image.new("RGB", (cols * 170 + pad, rows * 122 + 20 + small * 88), (16, 18, 22))
    d = ImageDraw.Draw(im)
    for i, (k, p) in enumerate(ims.items()):
        x, y = pad + i % cols * 170, pad + i // cols * 122
        im.paste(p.resize((160, 100), Image.LANCZOS), (x, y))
        d.text((x + 2, y + 101), k, fill=(150, 156, 168))
        x, y = pad + i % per * 74, rows * 122 + 20 + i // per * 88
        im.paste(p.crop((96, 0, 416, 320)).resize((64, 64), Image.LANCZOS), (x, y))
    im.save(path)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--src", type=Path, default=ROOT / "target/art")
    ap.add_argument("--sheet-only", action="store_true")
    ap.add_argument("--keys", nargs="*")
    a = ap.parse_args()
    mask = vignette()
    ims, total = {}, 0
    for p in sorted(a.src.glob("*.png")):
        if p.stem.startswith("_") or (a.keys and p.stem not in a.keys):
            continue
        ims[p.stem] = master(p, mask)
        if not a.sheet_only:
            OUT.mkdir(parents=True, exist_ok=True)
            data = encode(ims[p.stem])
            (OUT / f"{p.stem}.webp").write_bytes(data)
            total += len(data)
    sheet(ims, a.src / "_sheet.png")
    print(f"{len(ims)} pictures, {total} bytes, {a.src / '_sheet.png'}")


if __name__ == "__main__":
    main()
