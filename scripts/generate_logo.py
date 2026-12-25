"""Export the AnyLink logo and Windows icons. Requires Pillow and resvg-py."""

from io import BytesIO
from pathlib import Path
from xml.etree import ElementTree as ET

from PIL import Image
from resvg_py import svg_to_bytes

ASSETS = Path(__file__).resolve().parent.parent / "assets"
ICON_SIZES = (16, 20, 24, 28, 32, 40, 48, 56, 64, 80, 96, 128, 256)


def render(svg: ET.Element) -> Image.Image:
    png = svg_to_bytes(
        svg_string=ET.tostring(svg, encoding="unicode"),
        width=2048,
        skip_system_fonts=True,
    )
    with Image.open(BytesIO(png)) as image:
        return image.convert("RGBA").resize((1024, 1024), Image.Resampling.LANCZOS)


def main():
    ET.register_namespace("", "http://www.w3.org/2000/svg")
    svg = ET.parse(ASSETS / "logo.svg").getroot()
    render(svg).save(ASSETS / "logo.png", optimize=True)

    # Keep the same silhouette on both light and dark Windows surfaces.
    svg.set("viewBox", "0 0 100 100")
    mark = svg.find("{*}path[@id='mark']")
    if mark is None:
        raise ValueError("logo.svg must contain a path with id='mark'")
    svg.remove(mark)
    ET.SubElement(
        svg,
        mark.tag,
        fill=mark.attrib["fill"],
        d=(
            "M50 0 C68 0 77 0 83 2.7 A24.5 24.5 0 0 1 97.3 17 "
            "C100 23 100 32 100 50 S100 77 97.3 83 A24.5 24.5 0 0 1 83 97.3 "
            "C77 100 68 100 50 100 S23 100 17 97.3 A24.5 24.5 0 0 1 2.7 83 "
            "C0 77 0 68 0 50 S0 23 2.7 17 A24.5 24.5 0 0 1 17 2.7 "
            "C23 0 32 0 50 0 Z"
        ),
    )
    mark.set("fill", "white")
    svg.append(mark)
    render(svg).save(ASSETS / "logo.ico", sizes=[(n, n) for n in ICON_SIZES])


if __name__ == "__main__":
    main()
