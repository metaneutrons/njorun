#!/usr/bin/env python3
"""Generate a tiny Inter ASCII atlas and original Njörun mark (Pillow 12.0.0)."""
from pathlib import Path
from PIL import Image, ImageDraw, ImageFont
ROOT = Path(__file__).resolve().parents[2]
OUT = Path(__file__).parent / 'assets'
font = ImageFont.truetype(str(ROOT / 'assets/fonts/Inter-Regular.ttf'), 17)
atlas = bytearray()
for code in range(32, 127):
    tile = Image.new('1', (12, 22))
    ImageDraw.Draw(tile).text((0, 0), chr(code), font=font, fill=1)
    atlas.extend(bytes(tile.getdata()))
(OUT / 'font.bin').write_bytes(atlas)
# Same original folded-N geometry as assets/brand/mark.svg; no third-party artwork.
logo = Image.new('RGB', (320, 320), '#0c1d27')
draw = ImageDraw.Draw(logo)
draw.rounded_rectangle((28, 28, 292, 292), radius=72, fill='#142d3a')
for points, color in [([(82,222),(82,121),(131,82),(131,183)], '#75e0c2'),
                      ([(131,82),(222,184),(222,237),(131,135)], '#46bfae'),
                      ([(222,184),(222,109),(253,84),(253,212),(222,237)], '#a8eee1'),
                      ([(82,222),(131,183),(167,223),(139,247),(107,247)], '#c5f3e8')]:
    draw.polygon([(x-7.5,y-4.5) for x,y in points], fill=color)
logo = logo.resize((96,96), Image.Resampling.LANCZOS)
result = bytearray()
for r,g,b in logo.getdata():
    result.extend((((r>>3)<<11)|((g>>2)<<5)|(b>>3)).to_bytes(2,'little'))
(OUT / 'logo.rgb565').write_bytes(result)
