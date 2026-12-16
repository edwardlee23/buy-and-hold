# /// script
# requires-python = ">=3.11"
# dependencies = ["pillow>=11"]
# ///
"""產生程式圖示：排序過的收藏清單。

圖案是深藍圓角方塊上三列「封面方塊＋長條」，長條由長到短排列，右側一個向下箭頭，
表示「依某欄遞減排序的收藏清單」。原創圖案，不使用 Steam 商標或其外觀。

執行（在 repo 根目錄）：uv run assets/make_icon.py
輸出：assets/icon.ico（16、32、48、256）、assets/icon-256.png、assets/icon-16.png
32、48、256 由向量圖形超取樣縮小；16 是逐像素手繪，讓小尺寸也清楚。
"""

from pathlib import Path

from PIL import Image, ImageDraw

ASSETS = Path(__file__).resolve().parent

BG = (36, 54, 92, 255)  # 深藍底
BAR = (233, 238, 246, 255)  # 淡灰白長條
ARROW = (242, 177, 52, 255)  # 琥珀色箭頭
TILES = [
    (242, 177, 52, 255),  # 琥珀
    (232, 101, 90, 255),  # 珊瑚紅
    (79, 193, 176, 255),  # 青綠
]

# 以 256 為座標系的設計（x0, y0, x1, y1）。
ROWS_Y = [60, 112, 164]  # 每列上緣
ROW_H = 32
BAR_LEN = [100, 70, 40]


def draw_vector(size: int) -> Image.Image:
    """以 256 座標畫圖，先放大 8 倍再縮到 size，邊緣平滑。"""
    scale = 8
    big = size * scale
    k = big / 256
    img = Image.new("RGBA", (big, big), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)

    def box(x0, y0, x1, y1):
        return [round(x0 * k), round(y0 * k), round(x1 * k) - 1, round(y1 * k) - 1]

    d.rounded_rectangle(box(8, 8, 248, 248), radius=round(48 * k), fill=BG)
    for y, length, tile in zip(ROWS_Y, BAR_LEN, TILES):
        d.rounded_rectangle(box(36, y, 68, y + ROW_H), radius=round(6 * k), fill=tile)
        d.rounded_rectangle(
            box(80, y + 6, 80 + length, y + ROW_H - 6), radius=round(10 * k), fill=BAR
        )
    # 向下箭頭：箭身＋三角箭頭
    d.rectangle(box(196, 52, 216, 152), fill=ARROW)
    d.polygon(
        [(round(172 * k), round(146 * k)), (round(240 * k), round(146 * k)), (round(206 * k), round(204 * k))],
        fill=ARROW,
    )
    return img.resize((size, size), Image.Resampling.LANCZOS)


# 16px 逐像素手繪。. 透明、B 底、W 長條、A 琥珀、C 珊瑚、T 青綠
PIXELS_16 = [
    ".BBBBBBBBBBBBBB.",
    "BBBBBBBBBBBBBBBB",
    "BBBBBBBBBBBAABBB",
    "BAABWWWWWWBAABBB",
    "BAABWWWWWWBAABBB",
    "BBBBBBBBBBBAABBB",
    "BBBBBBBBBBBAABBB",
    "BCCBWWWWBBBAABBB",
    "BCCBWWWWBBBAABBB",
    "BBBBBBBBBAAAAAAB",
    "BBBBBBBBBBAAAABB",
    "BTTBWWBBBBBAABBB",
    "BTTBWWBBBBBBBBBB",
    "BBBBBBBBBBBBBBBB",
    "BBBBBBBBBBBBBBBB",
    ".BBBBBBBBBBBBBB.",
]
PALETTE_16 = {
    ".": (0, 0, 0, 0),
    "B": BG,
    "W": BAR,
    "A": ARROW,
    "C": TILES[1],
    "T": TILES[2],
}


def draw_16() -> Image.Image:
    img = Image.new("RGBA", (16, 16))
    for y, row in enumerate(PIXELS_16):
        assert len(row) == 16, f"第 {y} 列長度不是 16"
        for x, ch in enumerate(row):
            img.putpixel((x, y), PALETTE_16[ch])
    return img


def main() -> None:
    images = {16: draw_16(), **{s: draw_vector(s) for s in (32, 48, 256)}}
    images[256].save(ASSETS / "icon-256.png")
    images[16].save(ASSETS / "icon-16.png")
    order = [256, 48, 32, 16]
    images[256].save(
        ASSETS / "icon.ico",
        format="ICO",
        sizes=[(s, s) for s in order],
        append_images=[images[s] for s in order[1:]],
    )


if __name__ == "__main__":
    main()
