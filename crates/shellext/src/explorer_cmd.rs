//! Windows 11 `IExplorerCommand` + `IEnumExplorerCommand` + `IObjectWithSite`
//! implementation for the modern Windows 11 context menu (via Sparse Package identity).

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::copy_nonoverlapping;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use fileops_ipc::{DeleteMode, OperationKind};
use windows::core::{implement, Error, IUnknown, Interface, GUID, HRESULT, PWSTR};
use windows::Win32::Foundation::{BOOL, E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, S_FALSE, S_OK};
use windows::Win32::System::Com::{CoTaskMemAlloc, IBindCtx, IServiceProvider};
use windows::Win32::System::Ole::{IObjectWithSite, IObjectWithSite_Impl};
use windows::Win32::UI::Shell::{
    IEnumExplorerCommand, IEnumExplorerCommand_Impl, IExplorerCommand, IExplorerCommand_Impl,
    IFolderView2, IShellBrowser, IShellItem, IShellItemArray, SID_STopLevelBrowser, ECF_DEFAULT,
    ECF_HASSUBCOMMANDS, ECS_DISABLED, ECS_ENABLED, ECS_HIDDEN, SIGDN_FILESYSPATH,
};

use crate::clipboard::{has_clipboard_files, read_clipboard_files, set_clipboard_files, DropEffect};
use crate::com::DLL_REF_COUNT;
use crate::pipe_client::{dispatch_operation, is_service_active};

/// Role of a FileOps `IExplorerCommand` item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandRole {
    /// Root "FileOps" submenu.
    Root,
    /// Copy command.
    Copy,
    /// Cut command.
    Cut,
    /// Paste command.
    Paste,
    /// Delete command.
    Delete,
}

/// COM object implementing `IExplorerCommand` + `IObjectWithSite` for FileOps root and subcommands.
#[allow(missing_docs)]
#[implement(IExplorerCommand, IObjectWithSite)]
pub struct FileOpsExplorerCommand {
    role: CommandRole,
    site: Mutex<Option<IUnknown>>,
}

impl FileOpsExplorerCommand {
    /// Creates the top-level "FileOps" submenu command.
    pub fn root() -> Self {
        DLL_REF_COUNT.fetch_add(1, Ordering::Relaxed);
        Self {
            role: CommandRole::Root,
            site: Mutex::new(None),
        }
    }

    fn sub(role: CommandRole, site: Option<IUnknown>) -> Self {
        DLL_REF_COUNT.fetch_add(1, Ordering::Relaxed);
        Self {
            role,
            site: Mutex::new(site),
        }
    }
}

impl Drop for FileOpsExplorerCommand {
    fn drop(&mut self) {
        DLL_REF_COUNT.fetch_sub(1, Ordering::Relaxed);
    }
}

impl IObjectWithSite_Impl for FileOpsExplorerCommand_Impl {
    fn SetSite(&self, punksite: Option<&IUnknown>) -> windows::core::Result<()> {
        if let Ok(mut guard) = self.site.lock() {
            *guard = punksite.cloned();
        }
        Ok(())
    }

    #[allow(clippy::not_unsafe_ptr_arg_deref)]
    fn GetSite(
        &self,
        riid: *const GUID,
        ppvsite: *mut *mut core::ffi::c_void,
    ) -> windows::core::Result<()> {
        if ppvsite.is_null() {
            return Err(Error::from(windows::Win32::Foundation::E_POINTER));
        }
        unsafe { *ppvsite = std::ptr::null_mut() };
        let guard = self.site.lock().map_err(|_| Error::from(windows::Win32::Foundation::E_FAIL))?;
        if let Some(site) = guard.as_ref() {
            let hr = unsafe { site.query(riid, ppvsite) };
            if hr.is_ok() {
                Ok(())
            } else {
                Err(Error::from(hr))
            }
        } else {
            Err(Error::from(windows::Win32::Foundation::E_FAIL))
        }
    }
}

impl IExplorerCommand_Impl for FileOpsExplorerCommand_Impl {
    fn GetTitle(&self, _psiitemarray: Option<&IShellItemArray>) -> windows::core::Result<PWSTR> {
        let title = match self.role {
            CommandRole::Root => "FileOps",
            CommandRole::Copy => "Salin dengan FileOps",
            CommandRole::Cut => "Potong dengan FileOps",
            CommandRole::Paste => "Tempel dengan FileOps",
            CommandRole::Delete => "Hapus dengan FileOps",
        };
        alloc_co_task_pwstr(title)
    }

    fn GetIcon(&self, _psiitemarray: Option<&IShellItemArray>) -> windows::core::Result<PWSTR> {
        if let Some(spec) = crate::com::resolve_icon_resource_spec() {
            return alloc_co_task_pwstr(&spec);
        }
        Err(Error::from(E_NOTIMPL))
    }

    fn GetToolTip(&self, _psiitemarray: Option<&IShellItemArray>) -> windows::core::Result<PWSTR> {
        let tip = match self.role {
            CommandRole::Root => "Operasi berkas berkecepatan tinggi",
            CommandRole::Copy => "Salin item terpilih menggunakan FileOps",
            CommandRole::Cut => "Pindahkan item terpilih menggunakan FileOps",
            CommandRole::Paste => "Tempel item dari papan klip menggunakan FileOps",
            CommandRole::Delete => "Hapus item terpilih ke Recycle Bin via FileOps",
        };
        alloc_co_task_pwstr(tip)
    }

    fn GetCanonicalName(&self) -> windows::core::Result<GUID> {
        let id = match self.role {
            CommandRole::Root => 0xB4E8_A710_4D2B_4E91_9A6A_7F8D_0C31_0001u128,
            CommandRole::Copy => 0xB4E8_A710_4D2B_4E91_9A6A_7F8D_0C31_0011u128,
            CommandRole::Cut => 0xB4E8_A710_4D2B_4E91_9A6A_7F8D_0C31_0012u128,
            CommandRole::Paste => 0xB4E8_A710_4D2B_4E91_9A6A_7F8D_0C31_0013u128,
            CommandRole::Delete => 0xB4E8_A710_4D2B_4E91_9A6A_7F8D_0C31_0014u128,
        };
        Ok(GUID::from_u128(id))
    }

    fn GetState(
        &self,
        psiitemarray: Option<&IShellItemArray>,
        foktobeslow: BOOL,
    ) -> windows::core::Result<u32> {
        // Fail-open: hide FileOps menu when service is offline or integration is paused.
        if foktobeslow.as_bool() && !is_service_active() {
            return Ok(ECS_HIDDEN.0 as u32);
        }

        let count = item_count(psiitemarray);
        let state = match self.role {
            CommandRole::Root => ECS_ENABLED,
            CommandRole::Copy | CommandRole::Cut | CommandRole::Delete => {
                if count > 0 {
                    ECS_ENABLED
                } else {
                    ECS_DISABLED
                }
            }
            CommandRole::Paste => {
                if has_clipboard_files() {
                    ECS_ENABLED
                } else {
                    ECS_DISABLED
                }
            }
        };
        Ok(state.0 as u32)
    }

    fn Invoke(
        &self,
        psiitemarray: Option<&IShellItemArray>,
        _pbc: Option<&IBindCtx>,
    ) -> windows::core::Result<()> {
        let paths = extract_item_paths(psiitemarray);
        match self.role {
            CommandRole::Root => Ok(()),
            CommandRole::Copy => {
                let _ = set_clipboard_files(&paths, DropEffect::Copy);
                Ok(())
            }
            CommandRole::Cut => {
                let _ = set_clipboard_files(&paths, DropEffect::Move);
                Ok(())
            }
            CommandRole::Paste => {
                let dest = resolve_paste_destination(&paths, &self.site);
                if let (Some(dest_dir), Ok((clip_paths, effect))) = (dest, read_clipboard_files()) {
                    if !clip_paths.is_empty() {
                        let kind = match effect {
                            DropEffect::Copy => OperationKind::Copy,
                            DropEffect::Move => OperationKind::Move,
                        };
                        let _ = dispatch_operation(kind, clip_paths, Some(dest_dir), None);
                    }
                }
                Ok(())
            }
            CommandRole::Delete => {
                if !paths.is_empty() {
                    let _ = dispatch_operation(
                        OperationKind::Delete,
                        paths,
                        None,
                        Some(DeleteMode::RecycleBin),
                    );
                }
                Ok(())
            }
        }
    }

    fn GetFlags(&self) -> windows::core::Result<u32> {
        match self.role {
            CommandRole::Root => Ok(ECF_HASSUBCOMMANDS.0 as u32),
            _ => Ok(ECF_DEFAULT.0 as u32),
        }
    }

    fn EnumSubCommands(&self) -> windows::core::Result<IEnumExplorerCommand> {
        if self.role != CommandRole::Root {
            return Err(Error::from(E_NOTIMPL));
        }
        let current_site = self.site.lock().ok().and_then(|g| g.clone());
        let cmds: Vec<IExplorerCommand> = vec![
            FileOpsExplorerCommand::sub(CommandRole::Copy, current_site.clone()).into(),
            FileOpsExplorerCommand::sub(CommandRole::Cut, current_site.clone()).into(),
            FileOpsExplorerCommand::sub(CommandRole::Paste, current_site.clone()).into(),
            FileOpsExplorerCommand::sub(CommandRole::Delete, current_site).into(),
        ];
        Ok(FileOpsCommandEnum::new(cmds).into())
    }
}

fn resolve_paste_destination(
    selected_paths: &[String],
    site_mutex: &Mutex<Option<IUnknown>>,
) -> Option<String> {
    if let Some(first) = selected_paths.first() {
        let p = Path::new(first);
        if p.is_dir() {
            return Some(first.clone());
        }
        if let Some(parent) = p.parent() {
            return Some(parent.to_string_lossy().into_owned());
        }
    }

    // Background right-click: query active folder via IObjectWithSite -> IShellBrowser -> IFolderView2.
    let site = site_mutex.lock().ok().and_then(|g| g.clone())?;
    let sp: IServiceProvider = site.cast().ok()?;
    let browser: IShellBrowser = unsafe { sp.QueryService(&SID_STopLevelBrowser) }.ok()?;
    let view = unsafe { browser.QueryActiveShellView() }.ok()?;
    let fv2: IFolderView2 = view.cast().ok()?;
    let folder_item: IShellItem = unsafe { fv2.GetFolder() }.ok()?;
    let pwstr = unsafe { folder_item.GetDisplayName(SIGDN_FILESYSPATH) }.ok()?;
    if pwstr.is_null() {
        return None;
    }
    let path_str = unsafe { pwstr.to_string() }.ok();
    unsafe { windows::Win32::System::Com::CoTaskMemFree(Some(pwstr.0.cast())) };
    path_str
}

#[implement(IEnumExplorerCommand)]
struct FileOpsCommandEnum {
    commands: Vec<IExplorerCommand>,
    cursor: AtomicUsize,
}

impl FileOpsCommandEnum {
    fn new(commands: Vec<IExplorerCommand>) -> Self {
        DLL_REF_COUNT.fetch_add(1, Ordering::Relaxed);
        Self {
            commands,
            cursor: AtomicUsize::new(0),
        }
    }
}

impl Drop for FileOpsCommandEnum {
    fn drop(&mut self) {
        DLL_REF_COUNT.fetch_sub(1, Ordering::Relaxed);
    }
}

impl IEnumExplorerCommand_Impl for FileOpsCommandEnum_Impl {
    fn Next(
        &self,
        celt: u32,
        puicommand: *mut Option<IExplorerCommand>,
        pceltfetched: *mut u32,
    ) -> HRESULT {
        if puicommand.is_null() {
            return E_INVALIDARG;
        }
        let mut fetched = 0u32;
        let mut idx = self.cursor.load(Ordering::Acquire);
        let target = celt as usize;
        while (fetched as usize) < target && idx < self.commands.len() {
            // SAFETY: Caller provides array of `celt` `Option<IExplorerCommand>` slots.
            unsafe {
                std::ptr::write(
                    puicommand.add(fetched as usize),
                    Some(self.commands[idx].clone()),
                );
            }
            fetched += 1;
            idx += 1;
        }
        self.cursor.store(idx, Ordering::Release);
        if !pceltfetched.is_null() {
            // SAFETY: `pceltfetched` was verified non-null.
            unsafe { *pceltfetched = fetched };
        }
        if fetched == celt {
            S_OK
        } else {
            S_FALSE
        }
    }

    fn Skip(&self, celt: u32) -> windows::core::Result<()> {
        let cur = self.cursor.load(Ordering::Acquire);
        let next = cur.saturating_add(celt as usize).min(self.commands.len());
        self.cursor.store(next, Ordering::Release);
        if cur.saturating_add(celt as usize) <= self.commands.len() {
            Ok(())
        } else {
            Err(Error::from(S_FALSE))
        }
    }

    fn Reset(&self) -> windows::core::Result<()> {
        self.cursor.store(0, Ordering::Release);
        Ok(())
    }

    fn Clone(&self) -> windows::core::Result<IEnumExplorerCommand> {
        let cloned = FileOpsCommandEnum::new(self.commands.clone());
        cloned
            .cursor
            .store(self.cursor.load(Ordering::Acquire), Ordering::Release);
        Ok(cloned.into())
    }
}

fn item_count(arr: Option<&IShellItemArray>) -> u32 {
    let Some(a) = arr else {
        return 0;
    };
    // SAFETY: `a` is a valid `IShellItemArray`.
    unsafe { a.GetCount() }.unwrap_or(0)
}

fn extract_item_paths(arr: Option<&IShellItemArray>) -> Vec<String> {
    let Some(a) = arr else {
        return Vec::new();
    };
    let count = unsafe { a.GetCount() }.unwrap_or(0);
    let mut paths = Vec::with_capacity(count as usize);
    for i in 0..count {
        if let Ok(item) = unsafe { a.GetItemAt(i) } {
            if let Ok(pwstr) = unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) } {
                if !pwstr.is_null() {
                    if let Ok(s) = unsafe { pwstr.to_string() } {
                        paths.push(s);
                    }
                    // SAFETY: `GetDisplayName` allocates with `CoTaskMemAlloc`.
                    unsafe { windows::Win32::System::Com::CoTaskMemFree(Some(pwstr.0.cast())) };
                }
            }
        }
    }
    paths
}

fn alloc_co_task_pwstr(s: &str) -> windows::core::Result<PWSTR> {
    let wide: Vec<u16> = OsStr::new(s).encode_wide().chain(Some(0)).collect();
    let bytes = wide.len() * 2;
    // SAFETY: Allocating `bytes` via COM task allocator.
    let raw = unsafe { CoTaskMemAlloc(bytes) };
    if raw.is_null() {
        return Err(Error::from(E_OUTOFMEMORY));
    }
    // SAFETY: `raw` is valid for `wide.len()` UTF-16 code units.
    unsafe {
        copy_nonoverlapping(wide.as_ptr(), raw.cast::<u16>(), wide.len());
    }
    Ok(PWSTR(raw.cast::<u16>()))
}
