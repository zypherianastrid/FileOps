"""Captures screenshots of all FileOps React UI screens using Playwright."""

import http.server
import pathlib
import socketserver
import sys
import threading
from playwright.sync_api import sync_playwright

ROOT = pathlib.Path(__file__).resolve().parent.parent
UI_DIST = ROOT / "ui" / "dist"
OUT_DIR = ROOT / "docs" / "screenshots"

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
    OUT_DIR.mkdir(parents=True, exist_ok=True)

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
                context = browser.new_context()
                context.add_init_script(TAURI_INIT_JS)
                page = context.new_page()

                # 1. Progress View (560x440)
                page.set_viewport_size({"width": 560, "height": 440})
                page.goto(f"http://127.0.0.1:{port}/index.html", wait_until="networkidle")
                page.evaluate(
                    """() => window.__EMIT_TAURI_EVENT__("fileops://server-event", {
                        type: "progress",
                        payload: {
                          op_id: "11111111-1111-1111-1111-111111111111",
                          kind: "copy",
                          phase: "transferring",
                          source_summary: "D:\\\\Proyek\\\\Foto",
                          destination: "E:\\\\Cadangan",
                          current_item: "IMG_0412.CR3",
                          current_item_bytes: 3400000,
                          current_item_total_bytes: 10000000,
                          bytes_done: 18400000000,
                          bytes_total: 29700000000,
                          items_done: 796,
                          items_total: 1284,
                          enumeration_complete: true,
                          speed_bps: 432000000,
                          eta_seconds: 38,
                          priority: "normal",
                          active_workers: 16,
                          media_type: "nvme"
                        }
                    })"""
                )
                page.get_by_test_id("progress-view").wait_for()
                page.screenshot(path=str(OUT_DIR / "ui_progress.png"))

                # 2. Conflict Dialog (560x580)
                page.set_viewport_size({"width": 560, "height": 580})
                page.evaluate(
                    """() => window.__EMIT_TAURI_EVENT__("fileops://server-event", {
                        type: "conflict_prompt",
                        payload: {
                          op_id: "11111111-1111-1111-1111-111111111111",
                          conflict_id: "22222222-2222-2222-2222-222222222222",
                          source: { path: "D:\\\\Proyek\\\\Laporan-Q3.xlsx", size_bytes: 2516582, modified_unix_ms: 1796548320000, is_dir: false },
                          destination: { path: "E:\\\\Cadangan\\\\Laporan-Q3.xlsx", size_bytes: 2202009, modified_unix_ms: 1795252800000, is_dir: false }
                        }
                    })"""
                )
                page.get_by_test_id("conflict-dialog").wait_for()
                page.screenshot(path=str(OUT_DIR / "ui_conflict.png"))

                # 3. Error Dialog (600x360)
                page.set_viewport_size({"width": 600, "height": 360})
                page.goto(f"http://127.0.0.1:{port}/index.html", wait_until="networkidle")
                page.evaluate(
                    """() => window.__EMIT_TAURI_EVENT__("fileops://server-event", {
                        type: "error_prompt",
                        payload: {
                          op_id: "11111111-1111-1111-1111-111111111111",
                          error_id: "33333333-3333-3333-3333-333333333333",
                          path: "D:\\\\Proyek\\\\Foto\\\\IMG_0412.CR3",
                          win32_code: 5,
                          message: "Berkas mungkin sedang dipakai program lain atau membutuhkan izin administrator.",
                          can_elevate: true
                        }
                    })"""
                )
                page.get_by_test_id("error-dialog").wait_for()
                page.screenshot(path=str(OUT_DIR / "ui_error.png"))

                # 4. Queue & History View (880x600)
                page.set_viewport_size({"width": 880, "height": 600})
                page.goto(f"http://127.0.0.1:{port}/index.html", wait_until="networkidle")
                page.evaluate(
                    """() => {
                      window.__EMIT_TAURI_EVENT__("fileops://server-event", {
                        type: "queue_snapshot",
                        payload: {
                          operations: [
                            { op_id: "1", kind: "copy", phase: "transferring", source_summary: "D:\\\\Proyek\\\\Foto", destination: "E:\\\\Cadangan", current_item: "", current_item_bytes: 0, current_item_total_bytes: 0, bytes_done: 62, bytes_total: 100, items_done: 796, items_total: 1284, enumeration_complete: true, speed_bps: 432000000, eta_seconds: 38, priority: "normal", active_workers: 16, media_type: "nvme" },
                            { op_id: "2", kind: "move", phase: "transferring", source_summary: "C:\\\\Unduhan", destination: "D:\\\\Arsip", current_item: "", current_item_bytes: 0, current_item_total_bytes: 0, bytes_done: 18, bytes_total: 100, items_done: 43, items_total: 240, enumeration_complete: true, speed_bps: 0, eta_seconds: 12, priority: "normal", active_workers: 8, media_type: "ssd" }
                          ]
                        }
                      });
                      window.__EMIT_TAURI_EVENT__("fileops://server-event", {
                        type: "history_list",
                        payload: {
                          entries: [
                            { id: "h1", kind: "move", source_summary: "C:\\\\Temp\\\\Laporan", destination: "D:\\\\Arsip", total_bytes: 4096000, total_items: 12, elapsed_ms: 14, completed_unix_ms: 1796548000000, can_undo: true, is_undone: false },
                            { id: "h2", kind: "delete", source_summary: "D:\\\\Cache\\\\Old", destination: null, total_bytes: 1024000, total_items: 3, elapsed_ms: 8, completed_unix_ms: 1796547000000, can_undo: true, is_undone: false }
                          ]
                        }
                      });
                    }"""
                )
                page.get_by_test_id("queue-history-view").wait_for()
                page.screenshot(path=str(OUT_DIR / "ui_queue.png"))

                # 5. History View (880x600)
                page.get_by_role("button", name="Riwayat").click()
                page.get_by_role("searchbox").wait_for()
                page.screenshot(path=str(OUT_DIR / "ui_history.png"))

                # 6. Settings View (880x1000) including About/Version badge & service status
                page.set_viewport_size({"width": 880, "height": 1000})
                page.evaluate(
                    """() => window.__EMIT_TAURI_EVENT__("fileops://server-event", {
                        type: "service_status",
                        payload: {
                          service_pid: 4820,
                          version: "0.1.2",
                          integration_paused: false,
                          ioring_supported: true,
                          active_operations: 0,
                          queued_operations: 0,
                          is_elevated: true
                        }
                    })"""
                )
                page.get_by_role("button", name="Pengaturan").click()
                page.get_by_test_id("settings-view").wait_for()
                page.get_by_test_id("settings-version").wait_for()
                page.screenshot(path=str(OUT_DIR / "ui_settings.png"))

                # 7. Delete Choice Dialog (560x460)
                page.set_viewport_size({"width": 560, "height": 460})
                page.evaluate(
                    """() => window.__EMIT_TAURI_EVENT__("fileops://server-event", {
                        type: "delete_prompt",
                        payload: {
                          op_id: "11111111-1111-1111-1111-111111111111",
                          prompt_id: "44444444-4444-4444-4444-444444444444",
                          sources: ["D:\\\\Proyek\\\\Foto\\\\IMG_0412.CR3", "D:\\\\Proyek\\\\Foto\\\\IMG_0413.CR3"],
                          item_count: 2
                        }
                    })"""
                )
                page.get_by_test_id("delete-choice-dialog").wait_for()
                page.screenshot(path=str(OUT_DIR / "ui_delete_choice.png"))

                browser.close()
        finally:
            httpd.shutdown()

    print("Captured all 7 UI screenshots.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
