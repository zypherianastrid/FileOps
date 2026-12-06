"""Phase 1 verification suite using Python + Playwright."""

import http.server
import os
import pathlib
import socketserver
import subprocess
import sys
import threading
from playwright.sync_api import sync_playwright

ROOT = pathlib.Path(__file__).resolve().parent.parent
UI_DIST = ROOT / "ui" / "dist"


def verify_ui_with_playwright() -> None:
    if not (UI_DIST / "index.html").exists():
        raise AssertionError(f"Missing built frontend at {UI_DIST}")

    class QuietHandler(http.server.SimpleHTTPRequestHandler):
        def __init__(self, *args, **kwargs):
            super().__init__(*args, directory=str(UI_DIST), **kwargs)

        def log_message(self, format, *args):  # noqa: A002
            pass

    with socketserver.TCPServer(("127.0.0.1", 0), QuietHandler) as httpd:
        port = httpd.server_address[1]
        thread = threading.Thread(target=httpd.serve_forever, daemon=True)
        thread.start()
        try:
            with sync_playwright() as p:
                browser = p.chromium.launch(headless=True)
                page = browser.new_page()
                page.goto(f"http://127.0.0.1:{port}/index.html", wait_until="networkidle")
                page.get_by_test_id("queue-history-view").wait_for()
                assert "FileOps" in page.locator("nav").inner_text()
                browser.close()
        finally:
            httpd.shutdown()


def verify_no_stubs_or_todos() -> None:
    forbidden = ["TODO", "FIXME", "unimplemented!", "todo!"]
    for folder in ["crates", "ui/src", "ui/src-tauri/src"]:
        base = ROOT / folder
        for path in base.rglob("*"):
            if path.is_file() and path.suffix in {".rs", ".ts", ".tsx"}:
                text = path.read_text(encoding="utf-8")
                for marker in forbidden:
                    if marker in text:
                        raise AssertionError(f"Forbidden marker {marker!r} found in {path}")


def main() -> int:
    os.chdir(ROOT)
    verify_no_stubs_or_todos()
    verify_ui_with_playwright()
    print("Phase 1 Python + Playwright verification passed.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
