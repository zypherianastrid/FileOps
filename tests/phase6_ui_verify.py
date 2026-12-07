"""Phase 6 Playwright UI verification suite against built React frontend."""

import http.server
import pathlib
import socketserver
import sys
import threading
from playwright.sync_api import sync_playwright

ROOT = pathlib.Path(__file__).resolve().parent.parent
UI_DIST = ROOT / "ui" / "dist"


TAURI_INIT_JS = r"""
(() => {
  const callbacks = new Map();
  let nextId = 1;
  const listeners = new Map();
  window.__TAURI_INTERNALS__ = {
    metadata: {
      currentWindow: { label: "main" },
      currentWebview: { label: "main", windowLabel: "main" },
    },
    transformCallback(cb, once) {
      const id = nextId++;
      callbacks.set(id, (data) => {
        if (once) callbacks.delete(id);
        cb(data);
      });
      return id;
    },
    unregisterCallback(id) {
      callbacks.delete(id);
    },
    invoke(cmd, args) {
      if (cmd === "plugin:event|listen" && args) {
        const list = listeners.get(args.event) || [];
        list.push(args.handler);
        listeners.set(args.event, list);
        return Promise.resolve(args.handler);
      }
      return Promise.resolve(null);
    },
    convertFileSrc(path) {
      return path;
    },
  };
  window.__EMIT_TAURI_EVENT__ = (event, payload) => {
    const ids = listeners.get(event) || [];
    for (const id of ids) {
      const fn = callbacks.get(id);
      if (fn) fn({ event, id, payload });
    }
  };
})();
"""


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
                context = browser.new_context(viewport={"width": 880, "height": 640})
                context.add_init_script(TAURI_INIT_JS)
                page = context.new_page()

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
                assert "0.1.2" in page.get_by_test_id("settings-version").inner_text()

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

                # 4. Verify DeleteChoiceDialog appears on delete_prompt and shows both options
                page.evaluate(
                    """() => {
                        window.__EMIT_TAURI_EVENT__("fileops://server-event", {
                            type: "delete_prompt",
                            payload: {
                                op_id: "11111111-1111-1111-1111-111111111111",
                                prompt_id: "44444444-4444-4444-4444-444444444444",
                                sources: ["C:\\\\Temp\\\\example.txt"],
                                item_count: 1
                            }
                        });
                    }"""
                )
                dlg = page.get_by_test_id("delete-choice-dialog")
                dlg.wait_for()
                assert "Move to Recycle Bin" in dlg.inner_text()
                assert "Delete permanently" in dlg.inner_text()
                page.get_by_role("radio", name="Delete permanently").check()
                page.get_by_role("button", name="Delete").click()

                browser.close()
        finally:
            httpd.shutdown()

    print("Phase 6 Playwright UI verification passed.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
