"""Generates multi-resolution ICO and PNG assets from FileOpsLogo/fileops-icon.svg."""

import pathlib
import shutil
import struct
import sys
from playwright.sync_api import sync_playwright

ROOT = pathlib.Path(__file__).resolve().parent.parent


def main() -> int:
    svg_src = ROOT / "FileOpsLogo" / "fileops-icon.svg"
    if not svg_src.exists():
        raise FileNotFoundError(f"Missing {svg_src}")

    ui_assets = ROOT / "ui" / "src" / "assets"
    ui_assets.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(svg_src, ui_assets / "fileops-icon.svg")

    horiz_src = ROOT / "FileOpsLogo" / "fileops-logo-horizontal.svg"
    if horiz_src.exists():
        shutil.copyfile(horiz_src, ui_assets / "fileops-logo-horizontal.svg")

    svg_text = svg_src.read_text(encoding="utf-8")
    sizes = [16, 24, 32, 44, 48, 64, 128, 150, 256]
    png_map: dict[int, bytes] = {}

    with sync_playwright() as p:
        browser = p.chromium.launch(headless=True)
        page = browser.new_page()
        for sz in sizes:
            page.set_viewport_size({"width": sz, "height": sz})
            html = (
                "<!doctype html><html><body style='margin:0;padding:0;background:transparent;"
                f"overflow:hidden'><div style='width:{sz}px;height:{sz}px'>{svg_text}</div></body></html>"
            )
            page.set_content(html)
            page.evaluate(
                f"""() => {{
                    const s = document.querySelector('svg');
                    if (s) {{ s.setAttribute('width', '{sz}'); s.setAttribute('height', '{sz}'); }}
                }}"""
            )
            png_map[sz] = page.screenshot(omit_background=True)
        browser.close()

    icons_dir = ROOT / "ui" / "src-tauri" / "icons"
    icons_dir.mkdir(parents=True, exist_ok=True)
    (icons_dir / "icon.png").write_bytes(png_map[256])

    sparse_assets = ROOT / "packaging" / "sparse" / "Assets"
    sparse_assets.mkdir(parents=True, exist_ok=True)
    (sparse_assets / "Square150x150Logo.png").write_bytes(png_map[150])
    (sparse_assets / "Square44x44Logo.png").write_bytes(png_map[44])

    ico_sizes = [16, 24, 32, 48, 64, 128, 256]
    header = struct.pack("<HHH", 0, 1, len(ico_sizes))
    offset = 6 + 16 * len(ico_sizes)
    entries = bytearray()
    blobs = bytearray()
    for sz in ico_sizes:
        data = png_map[sz]
        dim = 0 if sz == 256 else sz
        entries += struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(data), offset)
        blobs += data
        offset += len(data)
    (icons_dir / "icon.ico").write_bytes(header + entries + blobs)

    print("Generated multi-res icon.ico, icon.png, and Sparse Package Assets.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
