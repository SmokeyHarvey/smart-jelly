"""Rewrites a mounted DMG's .DS_Store in Finder's classic record set.

dmgbuild writes the window as `bwsp`/`icvp` (the newer plist records). On one
Mac (2026-10-01) Finder honoured part of that -- no toolbar, the
icons in their column -- but ignored the window size and the background,
and opened a wide, dark, empty window. Installers that look right
everywhere carry only the classic records instead: `fwi0` (the window rectangle), `icvo` (icon view), `BKGD` + `pict`
(the background, as an alias) and `Iloc` per icon. This writes exactly that
set, and nothing else, so there is one description of the window for Finder
to read.

    python legacy_layout.py /Volumes/Smart\\ Jelly "Smart Jelly.app"

The geometry is the same as dmg_settings.py and background.html: a 400 x 490
window, 100 pt icons, the app at (200, 138), Applications at (200, 348).
"""
import os
import struct
import sys

from ds_store import DSStore
from mac_alias import Alias

WIDTH, HEIGHT = 400, 490
LEFT, TOP = 200, 120
ICON_SIZE = 100
TEXT_SIZE = 12
APP_AT = (200, 138)
APPLICATIONS_AT = (200, 348)


def main(volume: str, app_name: str) -> None:
    background = os.path.join(volume, ".background.tiff")
    if not os.path.exists(background):
        sys.exit(f"no background at {background}")
    alias = Alias.for_file(background).to_bytes()

    store = os.path.join(volume, ".DS_Store")
    if os.path.exists(store):
        os.remove(store)
    with DSStore.open(store, "w+") as d:
        # The window: top, left, bottom, right, then the view (icon view)
        # and four flag bytes that leave the toolbar and sidebar hidden.
        d["."]["fwi0"] = ("blob", struct.pack(">HHHH4s4s", TOP, LEFT, TOP + HEIGHT, LEFT + WIDTH, b"icnv", b"\0\0\0\0"))
        d["."]["fwvh"] = ("shor", HEIGHT)
        d["."]["fwsw"] = ("long", 0)
        # Icon view: icv4, icon size, free arrangement, labels at the bottom,
        # and the tail every Finder-made record carries.
        d["."]["icvo"] = (
            "blob",
            b"icv4" + struct.pack(">H", ICON_SIZE) + b"none" + b"botm"
            + bytes.fromhex("000000000000010000000000000000800000"),
        )
        d["."]["ICVO"] = ("bool", True)
        d["."]["icvt"] = ("shor", TEXT_SIZE)
        # The background picture, by alias.
        d["."]["BKGD"] = ("blob", b"PctB" + struct.pack(">I", len(alias)) + b"\0\0\0\0")
        d["."]["pict"] = ("blob", alias)
        d[app_name]["Iloc"] = APP_AT
        d["Applications"]["Iloc"] = APPLICATIONS_AT
        # Hidden files pushed out of sight, as Finder-made images do.
        for hidden in (".background.tiff", ".VolumeIcon.icns", ".DS_Store", ".fseventsd", ".Trashes"):
            d[hidden]["Iloc"] = (200, 1000)


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])
