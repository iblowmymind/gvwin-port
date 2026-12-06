"""Build the packaging icons from the native bitmap. Requires Pillow."""

from io import BytesIO
from pathlib import Path
from struct import pack

from PIL import Image

OUT = Path(__file__).resolve().parent.parent / "packaging"
ICO_SIZES = (16, 24, 32, 48, 64, 128, 256)
ICNS_SIZES = {
    b"ic07": 128, b"ic08": 256, b"ic09": 512,
    b"ic11": 32, b"ic12": 64, b"ic13": 256, b"ic14": 512, b"ic10": 1024,
}


def pixel_icon(source, size):
    if size == 48:
        return source.resize((size, size), Image.Resampling.LANCZOS)
    native = source.width
    # Keep whole source pixels, with transparent margins when the size isn't a multiple.
    artwork_size = size if size < native else size // native * native
    artwork = source.resize((artwork_size, artwork_size), Image.Resampling.NEAREST)
    if artwork_size == size:
        return artwork
    icon = Image.new("RGBA", (size, size))
    margin = (size - artwork_size) // 2
    icon.paste(artwork, (margin, margin))
    return icon


def icns_chunk(kind, data):
    return pack(">4sI", kind, len(data) + 8) + data


def write_icns(icons):
    elements = []
    # The 1x 16 and 32 px slots use planar RGB with a separate alpha mask.
    for size, rgb_kind, alpha_kind in ((16, b"is32", b"s8mk"), (32, b"il32", b"l8mk")):
        r, g, b, alpha = icons[size].split()
        channels = (r.tobytes(), g.tobytes(), b.tobytes())
        rgb = b"".join(
            bytes([len(block) - 1]) + block
            for channel in channels
            for offset in range(0, len(channel), 128)
            for block in [channel[offset:offset + 128]]
        )
        elements.extend((icns_chunk(rgb_kind, rgb), icns_chunk(alpha_kind, alpha.tobytes())))
    for kind, size in ICNS_SIZES.items():
        png = BytesIO()
        icons[size].save(png, format="PNG")
        elements.append(icns_chunk(kind, png.getvalue()))
    (OUT / "icon.icns").write_bytes(icns_chunk(b"icns", b"".join(elements)))


def main():
    with Image.open(OUT / "icon-source.png") as source:
        source = source.convert("RGBA")
    sizes = set(ICO_SIZES) | set(ICNS_SIZES.values())
    icons = {size: pixel_icon(source, size) for size in sizes}
    icons[1024].save(OUT / "icon.png")
    icons[512].save(OUT / "icon-512.png")
    icons[256].save(
        OUT / "icon.ico",
        sizes=[(size, size) for size in ICO_SIZES],
        append_images=[icons[size] for size in ICO_SIZES if size != 256],
    )
    write_icns(icons)


if __name__ == "__main__":
    main()
