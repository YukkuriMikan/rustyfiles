//! Ask Windows' immersive shell to show its input panel without changing the foreground app.

use std::sync::Mutex;

use windows::Win32::System::Com::{CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize, IServiceProvider};
use windows::core::{GUID, HRESULT, IUnknown_Vtbl, Interface, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Emoji = 1,
    Clipboard = 3,
}

impl View {
    pub const fn shortcut(self) -> &'static str {
        match self {
            Self::Emoji => "win+.",
            Self::Clipboard => "win+v",
        }
    }
}

const IMMERSIVE_SHELL: GUID = GUID::from_u128(0xc2f03a33_21f5_47fa_b4bb_156362a2f239);

windows_core::imp::define_interface!(ITouchKeyboardExperienceManager, ITouchKeyboardExperienceManager_Vtbl, 0x9516d866_ca0f_40ca_8997_efa618b50f99);

#[repr(C)]
pub struct ITouchKeyboardExperienceManager_Vtbl {
    base__: IUnknown_Vtbl,
    unused: usize,
    on_shell_hotkey: unsafe extern "system" fn(*mut std::ffi::c_void, i32) -> HRESULT,
}

/// May wait on Windows. Call on a background thread, never in the keyboard hook or on the UI thread.
pub fn show(view: View) -> Result<()> {
    // A stalled shell request must not tie up more workers or queue up requests for a later foreground window.
    static REQUEST: Mutex<()> = Mutex::new(());
    let Ok(_request) = REQUEST.try_lock() else { return Ok(()) };
    if super::mode::detect() != super::ShellMode::Shell {
        return Ok(());
    }

    // Issue 1097: Explorer's hotkey handling calls this immersive-shell service. ShellAppRuntime is already
    // started by the replacement shell, so ask its service to open the view for the app that still has focus.
    // SAFETY: this thread owns the COM initialization and drops its interfaces before uninitializing it.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let result = (|| {
            let shell: IServiceProvider = CoCreateInstance(&IMMERSIVE_SHELL, None, CLSCTX_LOCAL_SERVER)?;
            let manager: ITouchKeyboardExperienceManager = shell.QueryService(&ITouchKeyboardExperienceManager::IID)?;
            (manager.vtable().on_shell_hotkey)(manager.as_raw(), view as i32).ok()
        })();
        CoUninitialize();
        result
    }
}
