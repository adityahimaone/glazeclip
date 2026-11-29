# dmgbuild settings for GlazeClip macOS Drag-to-Applications installer (.dmg)
# Coordinates match packaging/macos/dmg-background.tiff (660 x 400 pt, @1x + @2x Retina).

import os

app_path = defines.get("app", "dist/GlazeClip.app")
app_name = os.path.basename(app_path)
bg_path = defines.get("background", "packaging/macos/dmg-background.tiff")
vol_icon = defines.get("icon", "crates/glazeclip/assets/AppIcon.icns")

format = "UDZO"

files = [app_path]
symlinks = {"Applications": "/Applications"}

if os.path.exists(vol_icon):
    badge_icon = None
    icon = vol_icon

background = bg_path

window_rect = ((200, 120), (660, 400))
default_view = "icon-view"
show_status_bar = False
show_tab_view = False
show_toolbar = False
show_pathbar = False
show_sidebar = False
sidebar_width = 0

icon_size = 128
text_size = 13
arrange_by = None
grid_offset = (0, 0)
grid_spacing = 100
scroll_position = (0, 0)
label_pos = "bottom"

# Exact icon centers matching the two frosted squircle cradles in dmg-background.tiff
icon_locations = {
    app_name: (175, 205),
    "Applications": (485, 205),
}
