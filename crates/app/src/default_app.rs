//! Windows: offer, once, to open CAD files with Stepper by default.
//!
//! Windows lets only the user choose default apps. So Stepper lists itself
//! as able to open its file types, for this user only, and opens the page
//! of Settings where the choice is made. Nothing is written before the
//! user agrees.

/// The offer is due: on Windows, never made before, and this .exe is
/// somewhere it will stay. Does not count as making it.
pub fn due() -> bool {
    let quiet = ["STEPPER_CAPTURE", "STEPPER_BENCH"].iter().any(|v| std::env::var_os(v).is_some());
    cfg!(windows) && !quiet && asked_file().is_some_and(|p| !p.exists()) && platform::offer()
}

/// Never offer again.
pub fn asked() {
    if let Some(p) = asked_file() {
        let _ = p.parent().map(std::fs::create_dir_all);
        let _ = std::fs::write(p, "");
    }
}

fn asked_file() -> Option<std::path::PathBuf> {
    Some(crate::update::data_dir()?.join("asked-default-app"))
}

pub use platform::{choose, repair};

#[cfg(not(windows))]
mod platform {
    pub fn offer() -> bool {
        false
    }
    pub fn choose() -> Result<(), String> {
        Err("only on Windows".into())
    }
    pub fn repair() {}
}

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;
    use std::path::{Path, PathBuf};

    /// The file types Stepper opens.
    const TYPES: [&str; 7] = [".step", ".stp", ".x_t", ".xmt_txt", ".dxf", ".glb", ".stl"];
    /// Offered under "Open with", but not claimed: Blender's own files stay
    /// with Blender when the user makes Stepper the default.
    const ALSO: [&str; 1] = [".blend"];
    const CLASS: &str = r"Software\Classes\Stepper.Model";
    const COMMAND: &str = r"Software\Classes\Stepper.Model\shell\open\command";
    const ABOUT: &str = r"Software\Stepper\Capabilities";

    type Hkey = *mut c_void;
    /// HKEY_CURRENT_USER, sign-extended as in winreg.h.
    const USER: Hkey = 0x8000_0001_u32 as i32 as isize as Hkey;
    const REG_SZ: u32 = 1;
    const RRF_RT_REG_SZ: u32 = 2;

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegSetKeyValueW(key: Hkey, sub: *const u16, name: *const u16, kind: u32, data: *const c_void, len: u32) -> i32;
        fn RegGetValueW(key: Hkey, sub: *const u16, name: *const u16, flags: u32, kind: *mut u32, data: *mut c_void, len: *mut u32) -> i32;
    }
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHChangeNotify(event: i32, flags: u32, a: *const c_void, b: *const c_void);
        fn ShellExecuteW(window: *mut c_void, verb: *const u16, file: *const u16, args: *const u16, dir: *const u16, show: i32) -> isize;
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    /// Set a text value of this user's registry, making its key if needed.
    fn set(key: &str, name: &str, value: &str) -> Result<(), String> {
        let (k, n, v) = (wide(key), wide(name), wide(value));
        // SAFETY: strings end in 0 and outlive the call; `len` is in bytes.
        let e = unsafe { RegSetKeyValueW(USER, k.as_ptr(), n.as_ptr(), REG_SZ, v.as_ptr().cast(), v.len() as u32 * 2) };
        if e == 0 { Ok(()) } else { Err(std::io::Error::from_raw_os_error(e).to_string()) }
    }

    fn get(key: &str, name: &str) -> Option<String> {
        let (k, n) = (wide(key), wide(name));
        let mut buf = [0u16; 2048];
        let mut len = size_of_val(&buf) as u32;
        // SAFETY: `len` is the buffer's size in bytes.
        let e = unsafe {
            RegGetValueW(USER, k.as_ptr(), n.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut len)
        };
        let end = buf.iter().position(|c| *c == 0)?;
        (e == 0).then(|| String::from_utf16_lossy(&buf[..end]))
    }

    fn exe() -> Option<PathBuf> {
        std::env::current_exe().ok()
    }

    pub fn offer() -> bool {
        // Chosen already, by "Open with > Always".
        let chosen = get(r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\.step\UserChoice", "ProgId")
            .is_some_and(|id| id.to_lowercase().contains("stepper"));
        settled() && !chosen
    }

    /// Opened from inside the zip, Stepper runs from a temporary folder.
    fn settled() -> bool {
        let real = |p: &Path| std::fs::canonicalize(p).unwrap_or(p.into());
        exe().is_some_and(|e| !real(&e).starts_with(real(&std::env::temp_dir())))
    }

    /// Tell Windows what Stepper opens, for the user's own account.
    pub fn register() -> Result<(), String> {
        let exe = exe().ok_or("Stepper's own path is unknown")?;
        let exe = exe.to_str().ok_or("Stepper's path has characters Windows cannot store")?;
        set(CLASS, "", "3D model")?;
        set(&format!(r"{CLASS}\DefaultIcon"), "", &format!("\"{exe}\",0"))?;
        set(COMMAND, "", &format!("\"{exe}\" \"%1\""))?;
        set(ABOUT, "ApplicationName", "Stepper")?;
        set(ABOUT, "ApplicationDescription", "A very fast 3D viewer for CAD files")?;
        for t in TYPES {
            set(&format!(r"Software\Classes\{t}\OpenWithProgids"), "Stepper.Model", "")?;
            set(&format!(r"{ABOUT}\FileAssociations"), t, "Stepper.Model")?;
        }
        for t in ALSO {
            set(&format!(r"Software\Classes\{t}\OpenWithProgids"), "Stepper.Model", "")?;
        }
        set(r"Software\RegisteredApplications", "Stepper", ABOUT)?;
        const SHCNE_ASSOCCHANGED: i32 = 0x0800_0000;
        // SAFETY: this event takes no items.
        unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, 0, std::ptr::null(), std::ptr::null()) };
        Ok(())
    }

    /// Register, then open Settings where defaults are chosen: at Stepper's
    /// own page on Windows 11, at the list of apps on Windows 10.
    pub fn choose() -> Result<(), String> {
        register()?;
        let (verb, page) = (wide("open"), wide("ms-settings:defaultapps?registeredAppUser=Stepper"));
        let none = std::ptr::null();
        // SAFETY: strings end in 0; the rest may be null.
        let r = unsafe { ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), page.as_ptr(), none, none, 1) };
        // Above 32 means it worked.
        if r > 32 { Ok(()) } else { Err("Settings did not open. Look for Default apps there".into()) }
    }

    /// The registered .exe was moved: point Windows at this one.
    pub fn repair() {
        let gone = get(COMMAND, "").is_some_and(|c| c.split('"').nth(1).is_some_and(|p| !Path::new(p).exists()));
        if gone && settled() {
            let _ = register();
        }
    }

    #[cfg(test)]
    mod tests {
        /// Changes the user's registry, so only on request (CI does).
        #[test]
        #[ignore]
        fn registers() {
            super::register().unwrap();
            let exe = std::env::current_exe().unwrap();
            assert_eq!(super::get(super::COMMAND, "").unwrap(), format!("\"{}\" \"%1\"", exe.display()));
            assert_eq!(super::get(r"Software\RegisteredApplications", "Stepper").unwrap(), super::ABOUT);
            let types = format!(r"{}\FileAssociations", super::ABOUT);
            assert!(super::TYPES.iter().all(|t| super::get(&types, t).as_deref() == Some("Stepper.Model")));
            assert_eq!(super::get(super::COMMAND, "no such value"), None);
        }
    }
}
