from collections import defaultdict
from math import ceil
from pathlib import Path
import re
import xml.etree.ElementTree as ET

from PIL import Image, ImageDraw, __version__


def draw_nonzero(draw, path_data, scale):
    crossings = defaultdict(list)
    for outline in re.findall(r"M([^Z]+)Z", path_data):
        points = [
            tuple(float(value) * scale for value in pair.split(","))
            for pair in outline.split("L")
        ]
        for (x0, y0), (x1, y1) in zip(points, points[1:] + points[:1]):
            if y0 == y1:
                continue
            direction = 1 if y1 > y0 else -1
            for row in range(ceil(min(y0, y1) - 0.5), ceil(max(y0, y1) - 0.5)):
                x = x0 + (row + 0.5 - y0) * (x1 - x0) / (y1 - y0)
                crossings[row].append((x, direction))

    # Sample at pixel centers. Reversed contours cut counters, while strokes
    # winding in the same direction stay filled wherever they overlap.
    for row, events in crossings.items():
        winding = 0
        start = 0
        for x, direction in sorted(events):
            end = ceil(x - 0.5)
            if winding and end > start:
                draw.line((start, row, end - 1, row), fill=255)
            start = end
            winding += direction


def export_mask(path):
    svg = ET.parse(path).getroot()
    size = tuple(int(svg.attrib[key]) for key in ("width", "height"))
    scale = 4
    canvas = Image.new("L", tuple(side * scale for side in size))
    draw = ImageDraw.Draw(canvas)
    for group in svg:
        draw_nonzero(draw, group[0].attrib["d"], scale)
    alpha = canvas.resize(size, Image.Resampling.LANCZOS)
    image = Image.new("RGBA", size, "white")
    image.putalpha(alpha)
    image.save(path.with_name(path.stem + "-v1.png"), compress_level=9)


if __name__ == "__main__":
    assert __version__ == "12.1.1", "Install Pillow 12.1.1"
    assets = Path(__file__).resolve().parents[1] / "crates/steam/src/cues/assets"
    for path in sorted(assets.glob("*.svg")):
        export_mask(path)
