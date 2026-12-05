"""Draw the application icon (an original design: a workstation screen showing a desktop with a
document, a folder and a pointer) and write packaging/icon.png (1024 px), icon.ico (Windows) and
icon.icns (macOS). Needs Pillow:  python3 scripts/make-icons.py"""
from pathlib import Path
from PIL import Image, ImageDraw

S = 1024
OUT = Path(__file__).resolve().parent.parent / "packaging"


def draw(size=S):
    k = size / S
    im = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    d = ImageDraw.Draw(im)
    r = lambda *v: [round(x * k) for x in v]
    # monitor body and stand
    d.rounded_rectangle(r(360, 820, 664, 900), radius=round(20 * k), fill=(150, 146, 136))
    d.rounded_rectangle(r(250, 880, 774, 940), radius=round(24 * k), fill=(176, 172, 160))
    d.rounded_rectangle(r(70, 90, 954, 840), radius=round(80 * k), fill=(214, 209, 196), outline=(120, 116, 106), width=max(1, round(10 * k)))
    # screen: the grey desktop
    d.rounded_rectangle(r(140, 160, 884, 760), radius=round(24 * k), fill=(190, 192, 196), outline=(60, 60, 64), width=max(1, round(8 * k)))
    # a document: page with a folded corner and text lines
    d.polygon(r(220, 240, 400, 240, 460, 300, 460, 560, 220, 560), fill=(255, 255, 255), outline=(20, 20, 20), width=max(1, round(6 * k)))
    d.polygon(r(400, 240, 400, 300, 460, 300), fill=(220, 220, 220), outline=(20, 20, 20), width=max(1, round(6 * k)))
    for i, w in enumerate((180, 200, 160, 200, 120)):
        y = 330 + i * 42
        d.rectangle(r(250, y, 250 + w, y + 14), fill=(40, 40, 40))
    # a folder
    d.polygon(r(540, 330, 640, 330, 670, 360, 800, 360, 800, 560, 540, 560), fill=(232, 196, 104), outline=(20, 20, 20), width=max(1, round(6 * k)))
    d.rectangle(r(540, 390, 800, 400), fill=(196, 160, 72))
    # the pointer
    d.polygon(r(600, 600, 600, 730, 632, 700, 660, 750, 684, 738, 656, 690, 700, 686), fill=(255, 255, 255), outline=(0, 0, 0), width=max(1, round(6 * k)))
    return im


def main():
    big = draw(S)
    big.save(OUT / "icon.png")
    big.save(OUT / "icon.ico", sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)])
    big.save(OUT / "icon.icns")
    draw(512).save(OUT / "icon-512.png")


if __name__ == "__main__":
    main()
