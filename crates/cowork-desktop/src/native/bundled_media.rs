//! The GStreamer inside the AppImage, which plays videos and sounds in presentations.
//!
//! It is in a folder of its own, since other programs that Cowork starts must not load it.

#[cfg(any(target_os = "linux", test))]
use std::ffi::OsString;
#[cfg(any(target_os = "linux", test))]
use std::path::{Path, PathBuf};

/// The packaging script puts it here (`scripts/linux_media.ts`).
const FOLDER: &str = "usr/libexec/cowork-media";
/// What tells GStreamer where its parts are.
const VARIABLES: [&str; 3] = [
    "GST_PLUGIN_SYSTEM_PATH_1_0",
    "GST_PLUGIN_SCANNER_1_0",
    "GST_REGISTRY_1_0",
];
/// The libraries that Rune asks for by name. Those that are loaded already come first.
#[cfg(target_os = "linux")]
const LIBRARIES: [&str; 4] = [
    "libgstreamer-1.0.so.0",
    "libgstapp-1.0.so.0",
    "libgstvideo-1.0.so.0",
    "libgstallocators-1.0.so.0",
];

#[cfg(target_os = "linux")]
fn cache() -> PathBuf {
    let own = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from);
    let own = own.filter(|path| path.is_absolute());
    let home = || std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache"));
    own.or_else(home).unwrap_or_else(std::env::temp_dir)
}

/// The folder in the AppImage that this program runs from.
#[cfg(any(target_os = "linux", test))]
fn folder(app_dir: Option<OsString>, program: &Path) -> Option<PathBuf> {
    let app_dir = PathBuf::from(app_dir?).canonicalize().ok()?;
    let folder = app_dir.join(FOLDER);
    // An AppImage that starts Cowork from elsewhere leaves its own folder in the environment.
    (program.canonicalize().ok()?.starts_with(&app_dir) && folder.is_dir()).then_some(folder)
}

#[cfg(any(target_os = "linux", test))]
fn settings(folder: &Path, cache: &Path) -> [(&'static str, PathBuf); 3] {
    let [plugins, scanner, registry] = VARIABLES;
    [
        (plugins, folder.join("plugins")),
        (scanner, folder.join("gst-plugin-scanner")),
        // The one of the system lists the plugins of the system.
        (registry, cache.join("cowork").join("gstreamer.bin")),
    ]
}

/// Makes videos and sounds use the GStreamer inside the AppImage, if this is one that has it.
/// Must run before other threads start.
#[cfg(target_os = "linux")]
pub fn use_bundled_media() {
    let Ok(program) = std::env::current_exe() else {
        return;
    };
    let Some(folder) = folder(std::env::var_os("APPDIR"), &program) else {
        return;
    };
    for (name, value) in settings(&folder, &cache()) {
        // SAFETY: `run` calls this first, while there is only the main thread.
        unsafe { std::env::set_var(name, value) };
    }
    for library in LIBRARIES {
        use std::os::unix::ffi::OsStrExt as _;
        let path = folder.join("lib").join(library);
        let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
            continue;
        };
        // SAFETY: the path ends with a zero. The library stays loaded, as GStreamer requires. If it
        // cannot be loaded, Rune looks for the one of the system.
        unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL) };
    }
}

/// Programs that Cowork starts use the GStreamer of the system.
pub fn forget_bundled_media(env: &mut std::collections::HashMap<String, String>) {
    let is_ours = |value: &String| value.contains(FOLDER);
    if env.get(VARIABLES[0]).is_some_and(is_ours) {
        for name in VARIABLES {
            env.remove(name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn only_the_app_image_that_cowork_runs_from_brings_media() {
        let home = tempfile::tempdir().unwrap();
        let app = home.path().join("app");
        let program = app.join("usr/bin/cowork-desktop");
        std::fs::create_dir_all(program.parent().unwrap()).unwrap();
        std::fs::write(&program, "").unwrap();
        let own = || Some(app.clone().into_os_string());
        assert_eq!(folder(None, &program), None);
        assert_eq!(folder(own(), &program), None);
        std::fs::create_dir_all(app.join(FOLDER)).unwrap();
        let found = folder(own(), &program).unwrap();
        assert!(found.ends_with(FOLDER));
        let other = home.path().join("cowork-desktop");
        std::fs::write(&other, "").unwrap();
        assert_eq!(folder(own(), &other), None);
    }

    #[test]
    fn started_programs_keep_the_settings_of_the_system() {
        let own = settings(
            &Path::new("/tmp/app").join(FOLDER),
            Path::new("/home/a/.cache"),
        );
        let mut env: HashMap<String, String> = own
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value.to_string_lossy().into_owned()))
            .collect();
        env.insert("PATH".into(), "/usr/bin".into());
        forget_bundled_media(&mut env);
        assert_eq!(env.len(), 1);
        // What the user set stays.
        let theirs = HashMap::from([(VARIABLES[0].to_owned(), "/opt/plugins".to_owned())]);
        let mut env = theirs.clone();
        forget_bundled_media(&mut env);
        assert_eq!(env, theirs);
    }
}
