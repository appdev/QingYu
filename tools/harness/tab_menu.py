"""A right-click on the tab strip stays on the strip.

The strip floats over the open document. Right-click a tab: its own menu opens and the document's
does not.

Build with `--features devtools`. FDL_BIN selects another build. Requires Pillow.
"""
from pathlib import Path
import os
import subprocess
import sys

from PIL import Image, ImageChops
from hlib import scratch_dir

here = Path(__file__).resolve().parent
work = scratch_dir("quiet-tab-menu-")
source = work / "source"
(source / "Inbox").mkdir(parents=True)
for name in ("Alpha", "Bravo"):
    (source / "Inbox" / f"{name}.md").write_text(f"# {name}\n\n" + "A paragraph of text.\n\n" * 40)
W, H = 1200, 760
TAB = (400, 24)
REST = f"move {W - 20} {H - 20}\nwait 500\n"
script = work / "script.txt"
script.write_text(f"""resize {W} {H}
wait 1500
row Alpha
wait 600
key cmd-t
wait 400
row Bravo
wait 800
{REST}shot before
rclick {TAB[0]} {TAB[1]}
{REST}shot tab
""")
run_dir = work / "run"
subprocess.run([sys.executable, str(here / "run.py"), str(script), str(source), str(run_dir)],
               env=dict(os.environ, FDL_NOBLINK="1"), check=True, timeout=120)
shots = {n: Image.open(run_dir / f"{n}.png").convert("RGB") for n in ("before", "tab")}
k = shots["before"].width / W


def changed(name, x0, y0, x1, y1):
    """Share of the pixels in a region (points) that differ clearly from before the click."""
    box = tuple(int(v * k) for v in (x0, y0, x1, y1))
    diff = ImageChops.difference(shots["before"].crop(box), shots[name].crop(box)).convert("L").point(lambda v: 255 if v > 24 else 0)
    return diff.histogram()[255] / (diff.width * diff.height)


# The tab's menu is 220 wide and the document's 256, both from the pointer: a strip past the
# first one's edge has the second one's rules, chevron and edge in it.
x, y = TAB
assert changed("tab", x + 10, y + 10, x + 210, y + 200) > 0.01, "the tab's menu didn't open"
beyond = changed("tab", x + 226, y + 60, x + 262, y + 160)
print(f"past the tab's menu {beyond:.4f}")
assert beyond < 0.001, "the document's menu opened behind the tab's"
print("tab strip: right-clicks stay on it")
