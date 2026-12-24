# Confluence art: renders the pictures (Cycles, on the GPU when it has OptiX).
#
#   blender -b --factory-startup -P tools/art/render.py -- [keys...] \
#       [--out DIR] [--draft]
#
# No keys renders every one, one after the other. The PNG masters go to DIR
# (default: target/art); tools/art/pack.py makes the app's WebP files and the
# contact sheet from them.
import argparse
import sys
import time
import traceback
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
sys.dont_write_bytecode = True

import gear  # noqa: E402
import effects  # noqa: E402
import kinds  # noqa: E402
import studio  # noqa: E402

SCENES = {**effects.SCENES, **gear.SCENES, **kinds.SCENES}


def main():
    ap = argparse.ArgumentParser(prog="render.py")
    ap.add_argument("keys", nargs="*")
    ap.add_argument("--out", type=Path, default=HERE.parent.parent / "target" / "art")
    ap.add_argument("--draft", action="store_true", help="small and grainy, for composing")
    ap.add_argument("--list", action="store_true")
    a = ap.parse_args(sys.argv[sys.argv.index("--") + 1 :] if "--" in sys.argv else [])
    if a.list:
        print("\n".join(SCENES))
        return
    unknown = [k for k in a.keys if k not in SCENES]
    if unknown:
        sys.exit(f"no such picture: {', '.join(unknown)}")
    a.out.mkdir(parents=True, exist_ok=True)
    quality = dict(size=(400, 250), samples=24) if a.draft else dict(size=(1024, 640), samples=72)  # packed at half size
    failed = []
    for key in a.keys or SCENES:
        build, accent = SCENES[key]
        t = time.time()
        try:
            studio.reset()
            shot = build(accent) or {}
            studio.shoot(a.out.resolve() / f"{key}.png", accent, **{**shot, **quality})
        except Exception:
            traceback.print_exc()
            failed.append(key)
            continue
        print(f"ART {key} {time.time() - t:.1f}s", flush=True)
    if failed:
        sys.exit(f"failed: {', '.join(failed)}")


if __name__ == "__main__":
    main()
