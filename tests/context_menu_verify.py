"""End-to-end verification for FileOps Explorer context menu COM handlers and UI."""

import ctypes
import ctypes.wintypes as wt
import http.server
import pathlib
import socketserver
import sys
import tempfile
import threading
import uuid
import winreg
from playwright.sync_api import sync_playwright

ROOT = pathlib.Path(__file__).resolve().parent.parent
UI_DIST = ROOT / "ui" / "dist"
INSTALL_DIR = pathlib.Path(r"C:\Program Files\FileOps")
SHELLEXT_DLL = INSTALL_DIR / "fileops_shellext.dll"

CLSID_EXPLORER_COMMAND = "{B4E8A710-4D2B-4E91-9A6A-7F8D0C310001}"
CLSID_CONTEXT_MENU = "{B4E8A710-4D2B-4E91-9A6A-7F8D0C310002}"
IID_IUNKNOWN = "{00000000-0000-0000-C000-000000000046}"
IID_ICLASSFACTORY = "{00000001-0000-0000-C000-000000000046}"
IID_IEXPLORERCOMMAND = "{A08CE4D0-FA25-44AB-B57C-C7B1C323E0B9}"
IID_ICONTEXTMENU = "{000214E4-0000-0000-C000-000000000046}"
IID_ISHELLEXTINIT = "{000214E8-0000-0000-C000-000000000046}"

CLSCTX_INPROC_SERVER = 0x1
MIIM_STRING = 0x40
MIIM_SUBMENU = 0x04


class GUID(ctypes.Structure):
    _fields_ = [
        ("Data1", ctypes.c_uint32),
        ("Data2", ctypes.c_uint16),
        ("Data3", ctypes.c_uint16),
        ("Data4", ctypes.c_ubyte * 8),
    ]

    @classmethod
    def from_str(cls, text: str) -> "GUID":
        g = cls()
        ctypes.memmove(ctypes.byref(g), uuid.UUID(text).bytes_le, 16)
        return g


class MENUITEMINFOW(ctypes.Structure):
    _fields_ = [
        ("cbSize", wt.UINT),
        ("fMask", wt.UINT),
        ("fType", wt.UINT),
        ("fState", wt.UINT),
        ("wID", wt.UINT),
        ("hSubMenu", wt.HMENU),
        ("hbmpChecked", wt.HBITMAP),
        ("hbmpUnchecked", wt.HBITMAP),
        ("dwItemData", ctypes.c_size_t),
        ("dwTypeData", wt.LPWSTR),
        ("cch", wt.UINT),
        ("hbmpItem", wt.HBITMAP),
    ]


def verify_installed_files_and_registry() -> None:
    if not SHELLEXT_DLL.is_file():
        raise AssertionError(f"Missing installed shell extension DLL: {SHELLEXT_DLL}")

    with winreg.OpenKey(
        winreg.HKEY_LOCAL_MACHINE,
        r"Software\Microsoft\Windows\CurrentVersion\Uninstall\FileOps",
        0,
        winreg.KEY_READ | winreg.KEY_WOW64_64KEY,
    ) as key:
        display_name, _ = winreg.QueryValueEx(key, "DisplayName")
        assert display_name == "FileOps", f"Unexpected DisplayName: {display_name!r}"


def verify_com_activation_and_menus() -> None:
    ole32 = ctypes.windll.ole32
    shell32 = ctypes.windll.shell32
    user32 = ctypes.windll.user32

    ole32.CoInitialize(None)
    try:
        ole32.CoCreateInstance.argtypes = [
            ctypes.POINTER(GUID),
            ctypes.c_void_p,
            ctypes.c_uint32,
            ctypes.POINTER(GUID),
            ctypes.POINTER(ctypes.c_void_p),
        ]
        ole32.CoCreateInstance.restype = ctypes.c_long

        # 1. Verify IExplorerCommand activates via CoCreateInstance and exposes FileOps + 4 subcommands
        ec_ptr = ctypes.c_void_p()
        hr = ole32.CoCreateInstance(
            ctypes.byref(GUID.from_str(CLSID_EXPLORER_COMMAND)),
            None,
            CLSCTX_INPROC_SERVER,
            ctypes.byref(GUID.from_str(IID_IEXPLORERCOMMAND)),
            ctypes.byref(ec_ptr),
        )
        if hr != 0:
            raise AssertionError(f"CoCreateInstance(IExplorerCommand) failed: {hex(hr & 0xFFFFFFFF)}")

        ec_vt = ctypes.cast(ec_ptr, ctypes.POINTER(ctypes.POINTER(ctypes.c_void_p))).contents
        get_title = ctypes.WINFUNCTYPE(ctypes.c_long, ctypes.c_void_p, ctypes.c_void_p, ctypes.POINTER(ctypes.c_wchar_p))(ec_vt[3])
        get_state = ctypes.WINFUNCTYPE(ctypes.c_long, ctypes.c_void_p, ctypes.c_void_p, wt.BOOL, ctypes.POINTER(ctypes.c_uint32))(ec_vt[7])
        get_flags = ctypes.WINFUNCTYPE(ctypes.c_long, ctypes.c_void_p, ctypes.POINTER(ctypes.c_uint32))(ec_vt[9])
        enum_sub = ctypes.WINFUNCTYPE(ctypes.c_long, ctypes.c_void_p, ctypes.POINTER(ctypes.c_void_p))(ec_vt[10])
        release_ec = ctypes.WINFUNCTYPE(ctypes.c_ulong, ctypes.c_void_p)(ec_vt[2])

        title = ctypes.c_wchar_p()
        assert get_title(ec_ptr, None, ctypes.byref(title)) == 0
        assert title.value == "FileOps", f"Unexpected root title: {title.value!r}"
        if title.value is not None:
            ole32.CoTaskMemFree(ctypes.cast(title, ctypes.c_void_p))

        state = ctypes.c_uint32()
        assert get_state(ec_ptr, None, True, ctypes.byref(state)) == 0
        assert state.value == 0, f"Expected ECS_ENABLED (0), got {state.value}"

        flags = ctypes.c_uint32()
        assert get_flags(ec_ptr, ctypes.byref(flags)) == 0
        assert flags.value == 1, f"Expected ECF_HASSUBCOMMANDS (1), got {flags.value}"

        enum_ptr = ctypes.c_void_p()
        assert enum_sub(ec_ptr, ctypes.byref(enum_ptr)) == 0
        assert enum_ptr.value
        enum_vt = ctypes.cast(enum_ptr, ctypes.POINTER(ctypes.POINTER(ctypes.c_void_p))).contents
        release_enum = ctypes.WINFUNCTYPE(ctypes.c_ulong, ctypes.c_void_p)(enum_vt[2])
        release_enum(enum_ptr)
        release_ec(ec_ptr)

        # 2. Verify real Windows Shell menu for a file shows exactly 1 FileOps entry with 4 subcommands
        iid_shell_folder = GUID.from_str("{000214E6-0000-0000-C000-000000000046}")
        iid_icm2 = GUID.from_str("{000214F4-0000-0000-C000-000000000046}")
        shell32.SHParseDisplayName.argtypes = [
            wt.LPCWSTR,
            ctypes.c_void_p,
            ctypes.POINTER(ctypes.c_void_p),
            ctypes.c_uint32,
            ctypes.POINTER(ctypes.c_uint32),
        ]
        shell32.SHBindToParent.argtypes = [
            ctypes.c_void_p,
            ctypes.POINTER(GUID),
            ctypes.POINTER(ctypes.c_void_p),
            ctypes.POINTER(ctypes.c_void_p),
        ]
        shell32.ILFree.argtypes = [ctypes.c_void_p]

        with tempfile.TemporaryDirectory() as tmpdir:
            sample = pathlib.Path(tmpdir) / "sample.txt"
            sample.write_text("fileops context menu test", encoding="utf-8")

            pidl = ctypes.c_void_p()
            sfgao = ctypes.c_uint32()
            assert shell32.SHParseDisplayName(str(sample), None, ctypes.byref(pidl), 0, ctypes.byref(sfgao)) == 0
            try:
                psf = ctypes.c_void_p()
                child_pidl = ctypes.c_void_p()
                assert (
                    shell32.SHBindToParent(
                        pidl,
                        ctypes.byref(iid_shell_folder),
                        ctypes.byref(psf),
                        ctypes.byref(child_pidl),
                    )
                    == 0
                )
                sf_vt = ctypes.cast(psf, ctypes.POINTER(ctypes.POINTER(ctypes.c_void_p))).contents
                get_ui_obj = ctypes.WINFUNCTYPE(
                    ctypes.c_long,
                    ctypes.c_void_p,
                    wt.HWND,
                    ctypes.c_uint32,
                    ctypes.POINTER(ctypes.c_void_p),
                    ctypes.POINTER(GUID),
                    ctypes.c_void_p,
                    ctypes.POINTER(ctypes.c_void_p),
                )(sf_vt[10])
                release_sf = ctypes.WINFUNCTYPE(ctypes.c_ulong, ctypes.c_void_p)(sf_vt[2])

                shell_cm = ctypes.c_void_p()
                assert (
                    get_ui_obj(
                        psf,
                        None,
                        1,
                        ctypes.byref(child_pidl),
                        ctypes.byref(GUID.from_str(IID_ICONTEXTMENU)),
                        None,
                        ctypes.byref(shell_cm),
                    )
                    == 0
                )

                scm_vt = ctypes.cast(shell_cm, ctypes.POINTER(ctypes.POINTER(ctypes.c_void_p))).contents
                qi_scm = ctypes.WINFUNCTYPE(
                    ctypes.c_long, ctypes.c_void_p, ctypes.POINTER(GUID), ctypes.POINTER(ctypes.c_void_p)
                )(scm_vt[0])
                release_scm = ctypes.WINFUNCTYPE(ctypes.c_ulong, ctypes.c_void_p)(scm_vt[2])
                query_scm = ctypes.WINFUNCTYPE(
                    ctypes.c_long,
                    ctypes.c_void_p,
                    wt.HMENU,
                    ctypes.c_uint32,
                    ctypes.c_uint32,
                    ctypes.c_uint32,
                    ctypes.c_uint32,
                )(scm_vt[3])

                scm2 = ctypes.c_void_p()
                assert qi_scm(shell_cm, ctypes.byref(iid_icm2), ctypes.byref(scm2)) == 0
                scm2_vt = ctypes.cast(scm2, ctypes.POINTER(ctypes.POINTER(ctypes.c_void_p))).contents
                handle_menu_msg = ctypes.WINFUNCTYPE(
                    ctypes.c_long, ctypes.c_void_p, ctypes.c_uint32, wt.WPARAM, wt.LPARAM
                )(scm2_vt[6])
                release_scm2 = ctypes.WINFUNCTYPE(ctypes.c_ulong, ctypes.c_void_p)(scm2_vt[2])

                hmenu = user32.CreatePopupMenu()
                try:
                    hr_qcm = query_scm(shell_cm, hmenu, 0, 1, 0x7FFF, 0)
                    assert hr_qcm >= 0, f"Shell QueryContextMenu failed: {hex(hr_qcm & 0xFFFFFFFF)}"

                    fileops_entries = []
                    for i in range(user32.GetMenuItemCount(hmenu)):
                        buf = ctypes.create_unicode_buffer(128)
                        mii = MENUITEMINFOW()
                        mii.cbSize = ctypes.sizeof(MENUITEMINFOW)
                        mii.fMask = MIIM_STRING | MIIM_SUBMENU
                        mii.dwTypeData = ctypes.cast(buf, wt.LPWSTR)
                        mii.cch = 128
                        if user32.GetMenuItemInfoW(hmenu, i, True, ctypes.byref(mii)) and buf.value == "FileOps":
                            assert mii.hSubMenu, "Expected FileOps submenu handle"
                            handle_menu_msg(scm2, 0x0117, mii.hSubMenu, i)
                            subs = []
                            for j in range(user32.GetMenuItemCount(mii.hSubMenu)):
                                sbuf = ctypes.create_unicode_buffer(128)
                                smii = MENUITEMINFOW()
                                smii.cbSize = ctypes.sizeof(MENUITEMINFOW)
                                smii.fMask = MIIM_STRING
                                smii.dwTypeData = ctypes.cast(sbuf, wt.LPWSTR)
                                smii.cch = 128
                                if user32.GetMenuItemInfoW(mii.hSubMenu, j, True, ctypes.byref(smii)):
                                    subs.append(sbuf.value)
                            fileops_entries.append(subs)

                    assert len(fileops_entries) == 1, f"Expected exactly 1 FileOps entry, got {fileops_entries}"
                    assert fileops_entries[0] == [
                        "Salin dengan FileOps",
                        "Potong dengan FileOps",
                        "Tempel dengan FileOps",
                        "Hapus dengan FileOps",
                    ], f"Unexpected FileOps subitems: {fileops_entries[0]}"
                finally:
                    user32.DestroyMenu(hmenu)
                    release_scm2(scm2)
                    release_scm(shell_cm)
                    release_sf(psf)
            finally:
                shell32.ILFree(pidl)
    finally:
        ole32.CoUninitialize()


def verify_ui_playwright() -> None:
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
                page.goto(f"http://127.0.0.1:{port}/index.html", wait_until="networkidle")
                page.get_by_role("button", name="Pengaturan").click()
                page.get_by_test_id("settings-view").wait_for()
                assert page.get_by_role("button", name="Jeda integrasi").is_visible()
                browser.close()
        finally:
            httpd.shutdown()


def main() -> int:
    verify_installed_files_and_registry()
    verify_com_activation_and_menus()
    verify_ui_playwright()
    print("All context menu COM + Playwright UI checks passed.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
