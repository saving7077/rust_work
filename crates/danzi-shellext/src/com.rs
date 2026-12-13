//! COM 구현: DllMain / DllGetClassObject / IClassFactory / IExplorerCommand.

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicIsize, AtomicUsize, Ordering};

use windows::Win32::Foundation::{
    CLASS_E_CLASSNOTAVAILABLE, E_NOTIMPL, E_POINTER, HINSTANCE, HMODULE, S_FALSE, S_OK,
};
use windows::Win32::System::Com::{IBindCtx, IClassFactory, IClassFactory_Impl};
use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows::Win32::UI::Shell::{
    IEnumExplorerCommand, IEnumExplorerCommand_Impl, IExplorerCommand, IExplorerCommand_Impl, IShellItemArray, SHStrDupW, SIGDN_FILESYSPATH,
};
use windows::core::{BOOL, GUID, HRESULT, IUnknown, Interface, PWSTR, Ref, Result, implement};

use crate::logic::{KINDS, Kind, PARENT_CLSID, any_visible, title, visible};

static MODULE: AtomicIsize = AtomicIsize::new(0);

#[unsafe(no_mangle)]
extern "system" fn DllMain(hinst: HINSTANCE, reason: u32, _reserved: *mut c_void) -> BOOL {
    if reason == 1 {
        // DLL_PROCESS_ATTACH
        MODULE.store(hinst.0 as isize, Ordering::Relaxed);
    }
    BOOL(1)
}

/// 이 DLL이 있는 폴더 (= 설치 폴더).
fn install_dir() -> Option<PathBuf> {
    let mut h = HMODULE(MODULE.load(Ordering::Relaxed) as *mut c_void);
    if h.0.is_null() {
        // DllMain 값이 없으면 이 함수의 주소로 자기 모듈을 찾는다. (FROM_ADDRESS | UNCHANGED_REFCOUNT)
        let mut m = HMODULE::default();
        let ok = unsafe {
            windows::Win32::System::LibraryLoader::GetModuleHandleExW(
                6,
                windows::core::PCWSTR(install_dir as usize as *const u16),
                &mut m,
            )
        };
        if ok.is_ok() {
            h = m;
        }
    }
    let mut buf = [0u16; 1024];
    let n = unsafe { GetModuleFileNameW(Some(h), &mut buf) } as usize;
    if n == 0 {
        return None;
    }
    PathBuf::from(String::from_utf16_lossy(&buf[..n])).parent().map(|p| p.to_path_buf())
}

/// 진단 로그: %LOCALAPPDATA%\DanziZIP\logs\shellext.log (실패해도 무시)
fn log(msg: &str) {
    use std::io::Write;
    let Some(base) = std::env::var_os("LOCALAPPDATA") else { return };
    let dir = PathBuf::from(base).join("DanziZIP").join("logs");
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("shellext.log")) {
        let _ = writeln!(f, "{msg}");
    }
}

fn paths_of(items: &Ref<IShellItemArray>) -> Vec<String> {
    let mut v = vec![];
    let Some(arr) = items.as_ref() else { return v };
    unsafe {
        let n = arr.GetCount().unwrap_or(0);
        for i in 0..n {
            if let Ok(item) = arr.GetItemAt(i) {
                if let Ok(name) = item.GetDisplayName(SIGDN_FILESYSPATH) {
                    v.push(name.to_string().unwrap_or_default());
                    windows::Win32::System::Com::CoTaskMemFree(Some(name.0 as *const c_void));
                }
            }
        }
    }
    v
}

fn dup(s: &str) -> Result<PWSTR> {
    let w: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe { SHStrDupW(windows::core::PCWSTR(w.as_ptr())) }
}

#[implement(IExplorerCommand)]
struct Command {
    kind: &'static Kind,
}

impl IExplorerCommand_Impl for Command_Impl {
    fn GetTitle(&self, items: Ref<IShellItemArray>) -> Result<PWSTR> {
        dup(&title(self.kind, &paths_of(&items)))
    }

    fn GetIcon(&self, _items: Ref<IShellItemArray>) -> Result<PWSTR> {
        menu_icon()
    }

    fn GetToolTip(&self, _items: Ref<IShellItemArray>) -> Result<PWSTR> {
        Err(E_NOTIMPL.into())
    }

    fn GetCanonicalName(&self) -> Result<GUID> {
        Ok(GUID::from_u128(self.kind.clsid))
    }

    fn GetState(&self, items: Ref<IShellItemArray>, _slow: BOOL) -> Result<u32> {
        // ECS_ENABLED = 0, ECS_HIDDEN = 2
        Ok(if visible(self.kind, &paths_of(&items)) { 0 } else { 2 })
    }

    fn Invoke(&self, items: Ref<IShellItemArray>, _bc: Ref<IBindCtx>) -> Result<()> {
        let paths = paths_of(&items);
        if paths.is_empty() {
            return Ok(());
        }
        let Some(dir) = install_dir() else { return Err(E_NOTIMPL.into()) };
        std::process::Command::new(dir.join("danzi-zip-gui.exe"))
            .arg("shell-run")
            .arg("--action")
            .arg(self.kind.action)
            .args(&paths)
            .spawn()
            .map_err(|_| windows::core::Error::from(E_NOTIMPL))?;
        Ok(())
    }

    fn GetFlags(&self) -> Result<u32> {
        Ok(0) // ECF_DEFAULT
    }

    fn EnumSubCommands(&self) -> Result<IEnumExplorerCommand> {
        Err(E_NOTIMPL.into())
    }
}

fn menu_icon() -> Result<PWSTR> {
    // 이 DLL 에 삽입된 아이콘 리소스(ID 101).
    let Some(d) = install_dir() else {
        log("GetIcon: install_dir failed");
        return Err(E_NOTIMPL.into());
    };
    let s = format!("{},-101", d.join("danzi_shellext.dll").display());
    log(&format!("GetIcon -> {s}"));
    dup(&s)
}

/// 최상위 "Danzi ZIP" 항목. 실제 동작은 하위 명령(`Command`)이 한다.
#[implement(IExplorerCommand)]
struct Parent;

impl IExplorerCommand_Impl for Parent_Impl {
    fn GetTitle(&self, _items: Ref<IShellItemArray>) -> Result<PWSTR> {
        dup("Danzi ZIP")
    }

    fn GetIcon(&self, _items: Ref<IShellItemArray>) -> Result<PWSTR> {
        menu_icon()
    }

    fn GetToolTip(&self, _items: Ref<IShellItemArray>) -> Result<PWSTR> {
        Err(E_NOTIMPL.into())
    }

    fn GetCanonicalName(&self) -> Result<GUID> {
        Ok(GUID::from_u128(PARENT_CLSID))
    }

    fn GetState(&self, items: Ref<IShellItemArray>, _slow: BOOL) -> Result<u32> {
        Ok(if any_visible(&paths_of(&items)) { 0 } else { 2 })
    }

    fn Invoke(&self, _items: Ref<IShellItemArray>, _bc: Ref<IBindCtx>) -> Result<()> {
        Ok(())
    }

    fn GetFlags(&self) -> Result<u32> {
        Ok(1) // ECF_HASSUBCOMMANDS
    }

    fn EnumSubCommands(&self) -> Result<IEnumExplorerCommand> {
        Ok(SubCommands { pos: AtomicUsize::new(0) }.into())
    }
}

#[implement(IEnumExplorerCommand)]
struct SubCommands {
    pos: AtomicUsize,
}

impl IEnumExplorerCommand_Impl for SubCommands_Impl {
    fn Next(&self, celt: u32, out: *mut Option<IExplorerCommand>, fetched: *mut u32) -> HRESULT {
        let mut n = 0u32;
        while n < celt {
            let i = self.pos.load(Ordering::Relaxed);
            let Some(kind) = KINDS.get(i) else { break };
            let cmd: IExplorerCommand = Command { kind }.into();
            unsafe { out.add(n as usize).write(Some(cmd)) };
            self.pos.store(i + 1, Ordering::Relaxed);
            n += 1;
        }
        if !fetched.is_null() {
            unsafe { *fetched = n };
        }
        if n == celt { S_OK } else { S_FALSE }
    }

    fn Skip(&self, celt: u32) -> Result<()> {
        self.pos.fetch_add(celt as usize, Ordering::Relaxed);
        Ok(())
    }

    fn Reset(&self) -> Result<()> {
        self.pos.store(0, Ordering::Relaxed);
        Ok(())
    }

    fn Clone(&self) -> Result<IEnumExplorerCommand> {
        Ok(SubCommands { pos: AtomicUsize::new(self.pos.load(Ordering::Relaxed)) }.into())
    }
}

enum Target {
    Parent,
    Kind(&'static Kind),
}

#[implement(IClassFactory)]
struct Factory {
    target: Target,
}

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(&self, outer: Ref<IUnknown>, riid: *const GUID, out: *mut *mut c_void) -> Result<()> {
        if out.is_null() || riid.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe { *out = std::ptr::null_mut() };
        if outer.is_some() {
            return Err(windows::Win32::Foundation::CLASS_E_NOAGGREGATION.into());
        }
        let cmd: IExplorerCommand = match self.target {
            Target::Parent => Parent.into(),
            Target::Kind(kind) => Command { kind }.into(),
        };
        unsafe { cmd.query(riid, out).ok() }
    }

    fn LockServer(&self, _lock: BOOL) -> Result<()> {
        Ok(())
    }
}

#[unsafe(no_mangle)]
extern "system" fn DllGetClassObject(rclsid: *const GUID, riid: *const GUID, out: *mut *mut c_void) -> HRESULT {
    if rclsid.is_null() || riid.is_null() || out.is_null() {
        return E_POINTER;
    }
    let clsid = unsafe { *rclsid }.to_u128();
    let target = if clsid == PARENT_CLSID {
        Target::Parent
    } else if let Some(kind) = KINDS.iter().find(|k| k.clsid == clsid) {
        Target::Kind(kind)
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let f: IClassFactory = Factory { target }.into();
    unsafe { f.query(riid, out) }
}

#[unsafe(no_mangle)]
extern "system" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

#[allow(dead_code)]
const _: HRESULT = S_OK;

#[cfg(test)]
mod tests {
    use super::*;

    unsafe fn make(kind: usize) -> IExplorerCommand {
        let mut out: *mut c_void = std::ptr::null_mut();
        let hr = DllGetClassObject(&GUID::from_u128(KINDS[kind].clsid), &IClassFactory::IID, &mut out);
        assert!(hr.is_ok(), "DllGetClassObject: {hr:?}");
        let f = unsafe { IClassFactory::from_raw(out) };
        unsafe { f.CreateInstance::<_, IExplorerCommand>(None::<&IUnknown>) }.unwrap()
    }

    #[test]
    fn factory_creates_commands_with_titles_and_state() {
        unsafe {
            let want = ["여기에 풀기", "알아서 풀기", "폴더\\ 에 풀기", "압축 파일 테스트", "ZIP으로 압축", "7z로 압축", "Danzi ZIP으로 압축..."];
            for (i, w) in want.iter().enumerate() {
                let c = make(i);
                let t = c.GetTitle(None::<&IShellItemArray>).unwrap();
                assert_eq!(t.to_string().unwrap(), *w);
                windows::Win32::System::Com::CoTaskMemFree(Some(t.0 as *const c_void));
                assert_eq!(c.GetState(None::<&IShellItemArray>, false).unwrap(), 0);
                assert_eq!(c.GetCanonicalName().unwrap(), GUID::from_u128(KINDS[i].clsid));
            }
        }
    }

    #[test]
    fn parent_has_subcommands() {
        unsafe {
            let mut out: *mut c_void = std::ptr::null_mut();
            let hr = DllGetClassObject(&GUID::from_u128(PARENT_CLSID), &IClassFactory::IID, &mut out);
            assert!(hr.is_ok(), "{hr:?}");
            let f = unsafe { IClassFactory::from_raw(out) };
            let p: IExplorerCommand = unsafe { f.CreateInstance::<_, IExplorerCommand>(None::<&IUnknown>) }.unwrap();
            let t = p.GetTitle(None::<&IShellItemArray>).unwrap();
            assert_eq!(t.to_string().unwrap(), "Danzi ZIP");
            assert_eq!(p.GetFlags().unwrap(), 1);
            let e = p.EnumSubCommands().unwrap();
            let mut got: [Option<IExplorerCommand>; 16] = Default::default();
            let mut n = 0u32;
            let _ = e.Next(&mut got, Some(&mut n));
            assert_eq!(n as usize, KINDS.len());
        }
    }

    #[test]
    fn unknown_clsid_is_rejected() {
        let mut out: *mut c_void = std::ptr::null_mut();
        let hr = DllGetClassObject(&GUID::from_u128(1), &IClassFactory::IID, &mut out);
        assert_eq!(hr, CLASS_E_CLASSNOTAVAILABLE);
    }
}