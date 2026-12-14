"""Build the Finder window without launching Finder or sending Apple events."""

from pathlib import Path
import sys

from dmgbuild import build_dmg


def layout(app: Path) -> dict:
    # Finder uses points. dmgbuild combines installer.png and installer@2x.png
    # into a single multi-resolution TIFF on the volume.
    return {
        "format": "UDZO",
        "filesystem": "HFS+",
        "files": [str(app)],
        "symlinks": {"Applications": "/Applications"},
        "icon": str(app / "Contents/Resources/Brazap.icns"),
        "hide_extensions": [app.name],
        "background": str(Path(__file__).with_name("installer.png")),
        "window_rect": ((160, 140), (660, 380)),
        "default_view": "icon-view",
        "show_toolbar": False,
        "show_sidebar": False,
        "show_status_bar": False,
        "icon_size": 112,
        "text_size": 14,
        "icon_locations": {app.name: (164, 161), "Applications": (496, 161)},
    }


if __name__ == "__main__":
    app, image = sys.argv[1:]
    build_dmg(image, "Brazap", settings=layout(Path(app)))
