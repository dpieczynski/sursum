// SPDX-License-Identifier: GPL-3.0-or-later
//! Where the desktop program keeps its library and where its web view keeps its own data.
//!
//! On Windows the library (database, backups, pictures, `sursum.log`) lives in
//! `%USERPROFILE%\Sursum`, not in `%LOCALAPPDATA%` (ADR 0033): the Microsoft Store installs the
//! program as an MSIX package, and Windows redirects a packaged program's writes to `AppData`
//! into the package's private folder, which it deletes when the program is uninstalled. Other
//! folders of the user's profile are written where they are, and OneDrive's folder backup moves
//! Desktop, Documents and Pictures, not this one, so nothing syncs the database mid-write. The
//! plain `sursum.exe` uses the same folder, so moving between the two keeps the songs.
//!
//! The web view's own data (its storage and cache) holds nothing that matters and may go with
//! the package: `%LOCALAPPDATA%\sursum\webview`. On Linux nothing changed: both live under
//! `$XDG_DATA_HOME/sursum`.

use std::ffi::OsString;
use std::path::PathBuf;

/// The kind of system the folders are named for; a parameter so that the Windows names are
/// tested on every system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum System {
    Windows,
    Unix,
}

const THIS_SYSTEM: System = if cfg!(windows) { System::Windows } else { System::Unix };

/// The library's folder; `None` when the environment names no home at all.
pub fn library() -> Option<PathBuf> {
    library_in(THIS_SYSTEM, &|name| std::env::var_os(name))
}

/// The web view's folder; `None` when the environment names no home at all.
pub fn web_view() -> Option<PathBuf> {
    web_view_in(THIS_SYSTEM, &|name| std::env::var_os(name))
}

type Env<'a> = &'a dyn Fn(&str) -> Option<OsString>;

/// A variable's value as a path, if it is set and not empty.
fn path(env: Env<'_>, name: &str) -> Option<PathBuf> {
    env(name).filter(|value| !value.is_empty()).map(PathBuf::from)
}

/// `$XDG_DATA_HOME/sursum`, or `~/.local/share/sursum`.
fn unix_data(env: Env<'_>) -> Option<PathBuf> {
    let base =
        path(env, "XDG_DATA_HOME").or_else(|| path(env, "HOME").map(|home| home.join(".local/share")))?;
    Some(base.join("sursum"))
}

fn library_in(system: System, env: Env<'_>) -> Option<PathBuf> {
    match system {
        System::Windows => path(env, "USERPROFILE").map(|home| home.join("Sursum")),
        System::Unix => unix_data(env),
    }
}

fn web_view_in(system: System, env: Env<'_>) -> Option<PathBuf> {
    let base = match system {
        System::Windows => path(env, "LOCALAPPDATA")?.join("sursum"),
        System::Unix => unix_data(env)?,
    };
    Some(base.join("webview"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<OsString> {
        move |name| pairs.iter().find(|(key, _)| *key == name).map(|(_, value)| OsString::from(value))
    }

    #[test]
    fn on_windows_the_library_is_outside_app_data_and_the_web_view_inside() {
        let windows = env(&[("USERPROFILE", r"C:\Users\ks"), ("LOCALAPPDATA", r"C:\Users\ks\AppData\Local")]);
        assert_eq!(library_in(System::Windows, &windows), Some(PathBuf::from(r"C:\Users\ks").join("Sursum")));
        assert_eq!(
            web_view_in(System::Windows, &windows),
            Some(PathBuf::from(r"C:\Users\ks\AppData\Local").join("sursum").join("webview"))
        );
    }

    #[test]
    fn on_linux_the_web_view_stays_beside_the_library() {
        let linux = env(&[("HOME", "/home/ks")]);
        assert_eq!(library_in(System::Unix, &linux), Some(PathBuf::from("/home/ks/.local/share/sursum")));
        assert_eq!(
            web_view_in(System::Unix, &linux),
            Some(PathBuf::from("/home/ks/.local/share/sursum/webview"))
        );
        let xdg = env(&[("HOME", "/home/ks"), ("XDG_DATA_HOME", "/data")]);
        assert_eq!(library_in(System::Unix, &xdg), Some(PathBuf::from("/data/sursum")));
    }

    #[test]
    fn no_home_means_no_folder() {
        let empty = env(&[("USERPROFILE", ""), ("HOME", "")]);
        assert_eq!(library_in(System::Windows, &empty), None);
        assert_eq!(library_in(System::Unix, &empty), None);
        assert_eq!(web_view_in(System::Windows, &empty), None);
    }
}
