#!/bin/zsh
# The 108 dp adaptive launcher layer, transparent Android 12+ splash icon and 512 px store icon
# from the full-bleed iOS AppIcon artwork (for adaptive/store icons without white corners) and
# assets/branding/app-icon.png (for the transparent splash icon).
set -e
root=${0:A:h}/../..; res=${0:A:h}/app/src/main/res
src=$root/assets/branding/app-icon.png
full=$root/packaging/ios/Assets.xcassets/AppIcon.appiconset/AppIcon-1024.png
python3 - "$src" "$full" "$res" <<'PY'
import os, sys
from PIL import Image
src, full_path, res = sys.argv[1], sys.argv[2], sys.argv[3]
art = Image.open(src).convert("RGBA")
full = Image.open(full_path).convert("RGB")

def splash_layer(px, inner):
    im = Image.new("RGBA", (px, px), (0, 0, 0, 0))
    a = art.resize((inner, inner), Image.LANCZOS)
    im.alpha_composite(a, ((px - inner) // 2,) * 2)
    return im

def adaptive_layer(px, inner):
    # Edge-clamp AppIcon-1024 outward so the full 108 dp adaptive canvas has zero seams or white corners.
    bg = Image.new("RGB", (px, px))
    fg = full.resize((inner, inner), Image.LANCZOS)
    off = (px - inner) // 2
    end = off + inner
    bg.paste(fg, (off, off))
    # Fill top and bottom strips from fg's top/bottom rows, then left and right columns.
    bg.paste(fg.crop((0, 0, inner, 1)).resize((inner, off)), (off, 0))
    bg.paste(fg.crop((0, inner - 1, inner, inner)).resize((inner, px - end)), (off, end))
    bg.paste(bg.crop((off, 0, off + 1, px)).resize((off, px)), (0, 0))
    bg.paste(bg.crop((end - 1, 0, end, px)).resize((px - end, px)), (end, 0))
    return bg

for name, k in [("mdpi", 1), ("hdpi", 1.5), ("xhdpi", 2), ("xxhdpi", 3), ("xxxhdpi", 4)]:
    d = f"{res}/mipmap-{name}"; os.makedirs(d, exist_ok=True)
    adaptive_layer(round(108 * k), round(76 * k)).save(f"{d}/ic_launcher_background.png", optimize=True)
    os.makedirs(f"{res}/drawable-{name}", exist_ok=True)
    splash_layer(round(240 * k), round(160 * k)).save(f"{res}/drawable-{name}/splash_icon.png", optimize=True)
full.resize((512, 512), Image.LANCZOS).save(f"{res}/../../../../store-icon-512.png", optimize=True)
PY
