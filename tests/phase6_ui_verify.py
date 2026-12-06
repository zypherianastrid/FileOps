"""Phase 6 Playwright UI verification suite against built React frontend."""

import http.server
import pathlib
import socketserver
import sys
import threading
from playwright.sync_api import sync_playwright

ROOT = pathlib.Path(__file__).resolve().parent.parent
UI_DIST = ROOT / "ui" / "dist"


def main() -> int:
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
                page = browser.new_page(viewport={"width": 880, "height": 640})

                # 1. Queue view loads cleanly
                page.goto(f"http://127.0.0.1:{port}/index.html", wait_until="networkidle")
                page.get_by_test_id("queue-history-view").wait_for()
                assert "Antrean" in page.locator("h1").inner_text()

                # 2. Switch to Riwayat tab
                page.get_by_role("button", name="Riwayat").click()
                assert page.locator("h1").inner_text() == "Riwayat"
                assert page.get_by_role("searchbox").is_visible()

                # 3. Switch to Pengaturan tab & test interactive controls
                page.get_by_role("button", name="Pengaturan").click()
                page.get_by_test_id("settings-view").wait_for()
                assert page.locator("h1").inner_text() == "Pengaturan"
                assert "0.1.1" in page.get_by_test_id("settings-version").inner_text()

                # Open custom conflict policy combobox & verify listbox
                page.get_by_role("combobox", name="Saat berkas bentrok").click()
                page.get_by_role("listbox", name="Saat berkas bentrok").wait_for()
                page.get_by_role("option", name="Simpan keduanya Beri nama baru secara otomatis").click()

                # Toggle Integration Pause -> verify state flips to Dijeda
                page.get_by_role("button", name="Jeda integrasi").click()
                assert page.get_by_role("button", name="Aktifkan integrasi").is_visible()

                # Switch language to English via custom combobox -> verify Settings heading updates
                page.get_by_role("combobox", name="Bahasa").click()
                page.get_by_role("listbox", name="Bahasa").wait_for()
                page.get_by_role("option", name="English English (US)").click()
                assert page.locator("h1").inner_text() == "Settings"

                browser.close()
        finally:
            httpd.shutdown()

    print("Phase 6 Playwright UI verification passed.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
