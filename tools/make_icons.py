"""앱 아이콘 생성 (PIL). 실행: python3 tools/make_icons.py"""
from PIL import Image, ImageDraw
import os

OUT = os.path.join(os.path.dirname(__file__), "..", "src-tauri", "icons")
os.makedirs(OUT, exist_ok=True)

def make(size):
    s = size * 4
    img = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    d.rounded_rectangle([0, 0, s - 1, s - 1], radius=int(s * 0.22), fill=(79, 70, 229, 255))
    # 음성 파형 막대 5개
    heights = [0.26, 0.48, 0.66, 0.40, 0.22]
    bw = s * 0.085
    gap = s * 0.062
    total = len(heights) * bw + (len(heights) - 1) * gap
    x = (s - total) / 2
    for h in heights:
        bh = s * h
        d.rounded_rectangle([x, (s - bh) / 2, x + bw, (s + bh) / 2], radius=bw / 2, fill=(255, 255, 255, 255))
        x += bw + gap
    return img.resize((size, size), Image.LANCZOS)

for name, size in [("32x32.png", 32), ("128x128.png", 128), ("128x128@2x.png", 256), ("icon.png", 512)]:
    make(size).save(os.path.join(OUT, name))
make(256).save(os.path.join(OUT, "icon.ico"), sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)])
print("icons written to", os.path.abspath(OUT))
