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

        # 1. Verify IExplorerCommand activates via Packaged COM Surrogate (CLSCTX_LOCAL_SERVER = 0x4)
        #    and exposes "FileOps" + all 4 localized subcommands
        ec_ptr = ctypes.c_void_p()
        hr = ole32.CoCreateInstance(
            ctypes.byref(GUID.from_str(CLSID_EXPLORER_COMMAND)),
            None,
            0x4,  # CLSCTX_LOCAL_SERVER (PackagedCom SurrogateServer)
            ctypes.byref(GUID.from_str(IID_IEXPLORERCOMMAND)),
            ctypes.byref(ec_ptr),
        )
        if hr != 0:
            raise AssertionError(
                f"CoCreateInstance(IExplorerCommand, CLSCTX_LOCAL_SERVER) failed: {hex(hr & 0xFFFFFFFF)}"
            )

        ec_vt = ctypes.cast(ec_ptr, ctypes.POINTER(ctypes.POINTER(ctypes.c_void_p))).contents
        get_title = ctypes.WINFUNCTYPE(
            ctypes.c_long, ctypes.c_void_p, ctypes.c_void_p, ctypes.POINTER(ctypes.c_wchar_p)
        )(ec_vt[3])
        get_state = ctypes.WINFUNCTYPE(
            ctypes.c_long, ctypes.c_void_p, ctypes.c_void_p, wt.BOOL, ctypes.POINTER(ctypes.c_uint32)
        )(ec_vt[7])
        get_flags = ctypes.WINFUNCTYPE(ctypes.c_long, ctypes.c_void_p, ctypes.POINTER(ctypes.c_uint32))(
            ec_vt[9]
        )
        enum_sub = ctypes.WINFUNCTYPE(ctypes.c_long, ctypes.c_void_p, ctypes.POINTER(ctypes.c_void_p))(
            ec_vt[10]
        )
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
        # IEnumExplorerCommand::Next is vtable index 3
        enum_next = ctypes.WINFUNCTYPE(
            ctypes.c_long,
            ctypes.c_void_p,
            ctypes.c_uint32,
            ctypes.POINTER(ctypes.c_void_p),
            ctypes.POINTER(ctypes.c_uint32),
        )(enum_vt[3])
        release_enum = ctypes.WINFUNCTYPE(ctypes.c_ulong, ctypes.c_void_p)(enum_vt[2])

        sub_arr = (ctypes.c_void_p * 4)()
        fetched = ctypes.c_uint32()
        hr_next = enum_next(enum_ptr, 4, sub_arr, ctypes.byref(fetched))
        assert hr_next == 0 and fetched.value == 4, (
            f"Expected 4 subcommands, got hr={hex(hr_next & 0xFFFFFFFF)}, fetched={fetched.value}"
        )
        sub_titles = []
        for idx in range(4):
            sub_p = ctypes.c_void_p(sub_arr[idx])
            sub_vt = ctypes.cast(sub_p, ctypes.POINTER(ctypes.POINTER(ctypes.c_void_p))).contents
            sub_get_title = ctypes.WINFUNCTYPE(
                ctypes.c_long, ctypes.c_void_p, ctypes.c_void_p, ctypes.POINTER(ctypes.c_wchar_p)
            )(sub_vt[3])
            sub_release = ctypes.WINFUNCTYPE(ctypes.c_ulong, ctypes.c_void_p)(sub_vt[2])
            st = ctypes.c_wchar_p()
            assert sub_get_title(sub_p, None, ctypes.byref(st)) == 0
            sub_titles.append(st.value)
            if st.value is not None:
                ole32.CoTaskMemFree(ctypes.cast(st, ctypes.c_void_p))
            sub_release(sub_p)

        assert sub_titles == [
            "Salin dengan FileOps",
            "Potong dengan FileOps",
            "Tempel dengan FileOps",
            "Hapus dengan FileOps",
        ], f"Unexpected IExplorerCommand subcommands: {sub_titles}"
        release_enum(enum_ptr)
        release_ec(ec_ptr)

        # 2. Verify classic IContextMenu + IShellExtInit activates cleanly via CoCreateInstance
        cm_ptr = ctypes.c_void_p()
        hr_cm = ole32.CoCreateInstance(
            ctypes.byref(GUID.from_str(CLSID_CONTEXT_MENU)),
            None,
            CLSCTX_INPROC_SERVER,
            ctypes.byref(GUID.from_str(IID_ICONTEXTMENU)),
            ctypes.byref(cm_ptr),
        )
        if hr_cm != 0:
            raise AssertionError(f"CoCreateInstance(IContextMenu) failed: {hex(hr_cm & 0xFFFFFFFF)}")
        cm_vt = ctypes.cast(cm_ptr, ctypes.POINTER(ctypes.POINTER(ctypes.c_void_p))).contents
        qi_cm = ctypes.WINFUNCTYPE(
            ctypes.c_long, ctypes.c_void_p, ctypes.POINTER(GUID), ctypes.POINTER(ctypes.c_void_p)
        )(cm_vt[0])
        release_cm = ctypes.WINFUNCTYPE(ctypes.c_ulong, ctypes.c_void_p)(cm_vt[2])
        sei_ptr = ctypes.c_void_p()
        assert qi_cm(cm_ptr, ctypes.byref(GUID.from_str(IID_ISHELLEXTINIT)), ctypes.byref(sei_ptr)) == 0
        sei_vt = ctypes.cast(sei_ptr, ctypes.POINTER(ctypes.POINTER(ctypes.c_void_p))).contents
        release_sei = ctypes.WINFUNCTYPE(ctypes.c_ulong, ctypes.c_void_p)(sei_vt[2])
        release_sei(sei_ptr)
        release_cm(cm_ptr)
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
