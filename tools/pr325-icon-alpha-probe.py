"""Compare exact Apple ICNS slot round-trips; probe branch only."""
from __future__ import annotations

import struct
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


def repair(expected: Path, template: Path, out: Path) -> None:
    base = {b'ic04': 'icon_16x16.png', b'ic05': 'icon_32x32.png'}
    src = template.read_bytes()
    assert struct.unpack_from('>4sI', src) == (b'icns', len(src))
    pos = 8
    body = bytearray()
    seen = set()
    while pos < len(src):
        tag, length = struct.unpack_from('>4sI', src, pos)
        assert 8 < length <= len(src) - pos and tag not in seen
        seen.add(tag)
        if tag in base:
            assert src[pos + 8:pos + 12] == b'ARGB'
            with Image.open(expected / base[tag]) as ref:
                assert ref.size == SLOTS[base[tag]]
                r, g, b, a = ref.convert('RGBa').split()
                # Legacy ICNS uses planar ARGB. Literal runs of up to 128
                # bytes avoid re-quantizing the approved premultiplied colors.
                payload = bytearray(b'ARGB')
                for channel in (a, r, g, b):
                    raw = channel.tobytes()
                    for start in range(0, len(raw), 128):
                        block = raw[start:start + 128]
                        payload.extend(bytes([len(block) - 1]) + block)
            body.extend(struct.pack('>4sI', tag, 8 + len(payload)) + payload)
        else:
            body.extend(src[pos:pos + length])
        pos += length
    assert seen == {*base, b'ic11', b'ic12', b'ic07', b'ic08', b'ic09', b'ic10', b'ic13', b'ic14', b'info'}
    out.write_bytes(struct.pack('>4sI', b'icns', len(body) + 8) + body)


if __name__ == '__main__':
    mode, *paths = sys.argv[1:]
    if mode == 'repair':
        repair(*map(Path, paths))
    elif mode in {'check', 'assert-known-failure'}:
        left, right = paths
        bad = check(Path(left), Path(right))
        assert bad == (BASE_SLOTS if mode == 'assert-known-failure' else set()), sorted(bad)
    else:
        raise ValueError(mode)
