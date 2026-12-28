"""Opening a document unfolds the sidebar down to it and scrolls to its row, in a scratch library.

Run 1, every folder folded: a link in the text opens Deep (Work › Sub), and Work and Sub unfold (`spot`).
Work is folded with ← and Deep opened with the link once more: they unfold again. The row of Last,
a big page under forty folders in Zoo, is on screen after a link opens it (`hoverrow` stops
the run otherwise). Then Work is folded while Deep stays in front, and the app quits. Run 2 on
that library: Deep is in front and Work still folded.

Build with `--features devtools` (`cargo build --profile quick --features devtools`); FDL_BIN selects
the build (default target/quick/quiet_md).
"""
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
from hlib import scratch_dir

here = Path(__file__).resolve().parent
work = scratch_dir("quiet-open-reveals-")
binary = os.environ.get("FDL_BIN") or str(here.parent.parent / "target" / "quick" / "quiet_md")

src = work / "source"
(src / ".quiet").mkdir(parents=True)
(src / ".quiet" / "preferences.json").write_text(json.dumps({
    "english": True, "language": "en", "seen_version": "9.9.9", "auto_update": False, "quick_hotkey": False}))
(src / ".quiet" / "settings.json").write_text(json.dumps({"home_sort": "title", "home_sort_dir": "asc"}))
(src / "Work" / "Sub").mkdir(parents=True)
(src / "Work" / "Sub" / "Deep.md").write_text("Back to [the start](../../Start.md).\n")
(src / "Zoo").mkdir()
(src / "Zoo" / "Last.md").write_text("Back to [the start](../Start.md).\n\n" + "A line of a big page, read on another thread.\n\n" * 60000)
for i in range(40):
    (src / "Zoo" / f"Folder {i:02}").mkdir()
(src / "Start.md").write_text("Go to [deep link](Work/Sub/Deep.md) or [last link](Zoo/Last.md).\n")
run_dir = work / "run"


def run(name, steps):
    """One launch on the library as the last left it, at the same path."""
    stash = work / "stash"
    shutil.rmtree(stash, ignore_errors=True)
    shutil.copytree(run_dir / "lib" if (run_dir / "lib").exists() else src, stash)
    (work / f"{name}.txt").write_text("resize 1100 800\nwait 1500\nmove 1 1\n" + steps)
    r = subprocess.run([sys.executable, str(here / "run.py"), str(work / f"{name}.txt"), str(stash), str(run_dir)],
                       env=dict(os.environ, FDL_BIN=binary, FDL_NOBLINK="1"), timeout=60, capture_output=True, text=True)
    log = (run_dir / "log").read_text(errors="replace") if (run_dir / "log").exists() else ""
    assert r.returncode == 0, f"run {name} failed: {r.stderr[-400:]}\n{log[-1500:]}"
    return log


def spot(log, label):
    m = re.search(rf'devtools: spot {label} view (\w+) page "(.*?)" open (\[.*?\])', log)
    assert m, f"no spot {label} in the log:\n{log[-1500:]}"
    print(f"{label}: {m.group(0)}")
    return m.group(2), json.loads(m.group(3))


# the keys to Deep's row, then ← to Sub, folding it, to Work, folding it
fold = "row Deep\nwait 300\n" + "key left\nwait 200\n" * 4
log = run("first", "row Start\nwait 700\nspot start\nclicktext deep link\nwait 800\nspot deep\nhoverrow Deep\nshot deep\n"
          + fold + "clicktext the start\nwait 700\nspot folded\nclicktext deep link\nwait 800\nspot again\n"
          "clicktext the start\nwait 700\nclicktext last link\nwait 1200\nspot last\nhoverrow Last\nshot last\n"
          "clicktext the start\nwait 700\nclicktext deep link\nwait 800\nhoverrow Deep\n" + fold + "spot left\nshot left\nwait 1800\n")
page, folders = spot(log, "start")
assert page == "Start" and "Work" not in folders, "everything starts folded"
page, folders = spot(log, "deep")
assert page == "Deep" and {"Work", "Sub"} <= set(folders), "a link to a hidden document should unfold the way to it"
assert "Work" not in spot(log, "folded")[1], "Work was folded with the keys"
page, folders = spot(log, "again")
assert page == "Deep" and {"Work", "Sub"} <= set(folders), "opened again, it unfolds again"
page, folders = spot(log, "last")
assert page == "Last" and "Zoo" in folders, "Zoo unfolds for Last"
page, folders = spot(log, "left")
assert page == "Deep" and "Work" not in folders, "Work folded with the keys, Deep still in front"

page, folders = spot(run("second", "spot back\n"), "back")
assert page == "Deep" and "Work" not in folders, "folded when the app quit, Work stays folded at launch"
print("ok", work)
