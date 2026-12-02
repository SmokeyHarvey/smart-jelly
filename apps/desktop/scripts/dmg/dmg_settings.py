# The DMG window, written straight into the image's .DS_Store by dmgbuild
# -- no Finder scripting, which macOS blocks for a terminal without the
# Automation permission (that is why release DMGs used to open as a plain,
# oversized Finder window).
#
#   dmgbuild -s scripts/dmg/dmg_settings.py -D app=".../Smart Jelly.app" \
#            -D background=".../background.tiff" "Smart Jelly" out.dmg
#
# Layout matches background.html: 400 x 490 points, Smart Jelly above,
# Applications below, the coral arrow between them.
import os

app = defines["app"]  # noqa: F821 -- provided by dmgbuild
app_name = os.path.basename(app)

# Writable when the release script post-processes the layout
# (legacy_layout.py) before compressing; UDZO otherwise.
format = defines.get("format", "UDZO")  # noqa: F821
compression_level = 9
filesystem = "HFS+"
size = None

files = [app]
symlinks = {"Applications": "/Applications"}
# The mounted disk wears the app's own icon, not a blank white drive.
icon = os.path.join(app, "Contents", "Resources", "icon.icns")

background = defines["background"]  # noqa: F821

show_status_bar = False
show_tab_view = False
show_toolbar = False
show_pathbar = False
show_sidebar = False
sidebar_width = 0

window_rect = ((240, 160), (400, 490))
default_view = "icon-view"
show_icon_preview = False
include_icon_view_settings = True
include_list_view_settings = False

arrange_by = None
grid_offset = (0, 0)
grid_spacing = 100
scroll_position = (0, 0)
label_pos = "bottom"
text_size = 13
icon_size = 100

icon_locations = {
    app_name: (200, 138),
    "Applications": (200, 348),
}
