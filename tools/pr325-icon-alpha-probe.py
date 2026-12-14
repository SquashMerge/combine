"""Compare exact Apple ICNS slot round-trips; probe branch only."""
from __future__ import annotations

import shutil
import sys
from pathlib import Path

from PIL import Image, ImageChops

BASE_SLOTS = {"icon_16x16.png", "icon_32x32.png"}
SLOTS = {
    f"icon_{size}x{size}{suffix}.png": (size * scale,) * 2
    for size in (16, 32, 128, 256, 512)
    for suffix, scale in (("", 1), ("@2x", 2))
}


def check(expected: Path, actual: Path) -> set[str]:
    failures = set()
    assert {p.name for p in actual.glob('*.png')} == SLOTS.keys()
    for name, dims in sorted(SLOTS.items()):
        with Image.open(expected / name) as source, Image.open(actual / name) as decoded:
            assert source.size == decoded.size == dims, name
            data = ImageChops.difference(source.convert('RGBa'), decoded.convert('RGBa'))
            extrema = data.getextrema()
            assert isinstance(extrema, tuple) and len(extrema) == 4 and all(isinstance(pair, tuple) for pair in extrema)
            r, g, b, a = (pair[1] for pair in extrema if isinstance(pair, tuple))
            print(f'{name}: premultiplied delta ≤ {max(r, g, b)}; alpha delta ≤ {a}')
            if max(r, g, b) > (2 if name in BASE_SLOTS else 0) or a:
                failures.add(name)
    return failures


def prepare(expected: Path, inputs: Path) -> None:
    shutil.copytree(expected, inputs)
    for name in sorted(BASE_SLOTS):
        with Image.open(expected / name) as source:
            rgba = source.convert('RGBA')
            # The two Apple legacy ARGB payloads are decoded as premultiplied.
            # Supply those byte values in the iconutil source PNG; do not change
            # the display reference or touch any modern/Retina PNG payload.
            r, g, b, a = rgba.convert('RGBa').split()
            Image.merge('RGBA', (r, g, b, a)).save(inputs / name)
    assert {name for name in SLOTS if (expected / name).read_bytes() != (inputs / name).read_bytes()} == BASE_SLOTS


if __name__ == '__main__':
    mode, left, right = sys.argv[1:]
    if mode == 'prepare':
        prepare(Path(left), Path(right))
    elif mode in {'check', 'assert-known-failure'}:
        bad = check(Path(left), Path(right))
        assert bad == (BASE_SLOTS if mode == 'assert-known-failure' else set()), sorted(bad)
    else:
        raise ValueError(mode)
