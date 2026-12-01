//! OS-specific helpers: GUI PATH repair, JDK discovery, download target strings.

use std::path::{Path, PathBuf};

pub fn home_dir() -> String {
    std::env::var("HOME").unwrap_or_else(|_| "/tmp".into())
}

/// macOS apps launched from Finder/Dock inherit launchd's minimal PATH
/// (/usr/bin:/bin:/usr/sbin:/sbin), so Homebrew, nvm, bun, npm-global etc. are
/// invisible. Ask the user's login shell for its PATH and merge it in.
#[cfg(target_os = "macos")]
pub fn fix_gui_path() {
    use std::process::{Command, Stdio};
    use std::sync::mpsc;
    use std::time::Duration;

    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let out = Command::new(shell)
            .args(["-ilc", "printf '__PATH__%s__PATH__' \"$PATH\""])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output();
        let _ = tx.send(out);
    });

    let mut parts: Vec<String> = Vec::new();
    // A misbehaving shell rc must never block app startup.
    if let Ok(Ok(out)) = rx.recv_timeout(Duration::from_secs(3)) {
        let text = String::from_utf8_lossy(&out.stdout);
        if let Some(p) = text.split("__PATH__").nth(1) {
            parts.extend(p.split(':').map(str::to_string));
        } else {
            eprintln!("vn2apk: could not read PATH from login shell; using fallbacks");
        }
    } else {
        eprintln!("vn2apk: login shell PATH lookup timed out; using fallbacks");
    }

    let home = home_dir();
    parts.extend([
        "/opt/homebrew/bin".to_string(),
        "/opt/homebrew/sbin".to_string(),
        "/usr/local/bin".to_string(),
        format!("{home}/.npm-global/bin"),
        format!("{home}/.bun/bin"),
    ]);
    if let Ok(existing) = std::env::var("PATH") {
        parts.extend(existing.split(':').map(str::to_string));
    }

    let mut seen = std::collections::HashSet::new();
    let merged: Vec<String> = parts
        .into_iter()
        .filter(|p| !p.is_empty() && seen.insert(p.clone()))
        .collect();
    std::env::set_var("PATH", merged.join(":"));
}

#[cfg(not(target_os = "macos"))]
pub fn fix_gui_path() {}

/// Read the major Java version from `<java_home>/release` (JAVA_VERSION="21.0.5").
pub fn java_major(java_home: &Path) -> Option<u32> {
    let text = std::fs::read_to_string(java_home.join("release")).ok()?;
    parse_java_major(&text)
}

fn parse_java_major(release: &str) -> Option<u32> {
    let line = release.lines().find(|l| l.starts_with("JAVA_VERSION="))?;
    let v = line.trim_start_matches("JAVA_VERSION=").trim_matches('"');
    let mut it = v.split(['.', '_', '-', '+']);
    let first: u32 = it.next()?.parse().ok()?;
    // Legacy "1.8.0" style
    if first == 1 {
        it.next()?.parse().ok()
    } else {
        Some(first)
    }
}

/// Gradle 8.7 (cordova-android 13) can't read Java 22+ class files: prefer 21, then 17.
pub fn java_score(major: Option<u32>) -> i32 {
    match major {
        Some(21) => 100,
        Some(17) => 90,
        Some(m) if m < 21 => 50 + m as i32,
        Some(_) => 40,
        None => 0,
    }
}

/// Every JDK home we can find on this machine (not ranked).
pub fn jdk_candidates() -> Vec<PathBuf> {
    let mut homes: Vec<PathBuf> = Vec::new();
    let home = home_dir();

    let mut scan = |dir: &Path, suffix: &str| {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for e in entries.flatten() {
                homes.push(e.path().join(suffix));
            }
        }
    };

    if cfg!(target_os = "macos") {
        scan(Path::new("/Library/Java/JavaVirtualMachines"), "Contents/Home");
        scan(
            &PathBuf::from(&home).join("Library/Java/JavaVirtualMachines"),
            "Contents/Home",
        );
        for brew in ["/opt/homebrew/opt", "/usr/local/opt"] {
            for f in ["openjdk@21", "openjdk@17", "openjdk"] {
                homes.push(PathBuf::from(brew).join(f).join("libexec/openjdk.jdk/Contents/Home"));
            }
        }
        // Toolchain-page install (Temurin tarball keeps the .jdk bundle layout)
        homes.push(PathBuf::from(&home).join("jdk/Contents/Home"));
    } else {
        scan(Path::new("/usr/lib/jvm"), "");
    }
    homes.push(PathBuf::from(&home).join("jdk"));

    homes
        .into_iter()
        .filter(|p| p.join("bin/java").exists())
        .collect()
}

/// Best JDK on this machine for Android/Gradle builds.
pub fn best_jdk() -> Option<PathBuf> {
    jdk_candidates()
        .into_iter()
        .max_by_key(|p| java_score(java_major(p)))
}

/// Path to a JDK tool (keytool, java) — prefers the configured JAVA_HOME, then the
/// best detected JDK, then bare name on PATH. On macOS /usr/bin/keytool is only a
/// stub that errors when no JDK is registered, so avoid it when we can.
pub fn jdk_tool(java_home: &str, tool: &str) -> String {
    if !java_home.is_empty() {
        let p = Path::new(java_home).join("bin").join(tool);
        if p.exists() {
            return p.to_string_lossy().into_owned();
        }
    }
    best_jdk()
        .map(|h| h.join("bin").join(tool))
        .filter(|p| p.exists())
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| tool.to_string())
}

/// JAVA_HOME inside a JDK extracted to `dir` by the Toolchain installer.
pub fn installed_jdk_home(dir: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("{dir}/Contents/Home")
    } else {
        dir.to_string()
    }
}

/// (adoptium os, adoptium arch)
pub fn adoptium_target() -> (&'static str, &'static str) {
    let os = if cfg!(target_os = "macos") { "mac" } else { "linux" };
    let arch = if cfg!(target_arch = "aarch64") { "aarch64" } else { "x64" };
    (os, arch)
}

/// e.g. "darwin-arm64", "linux-x64"
pub fn node_target() -> &'static str {
    match (cfg!(target_os = "macos"), cfg!(target_arch = "aarch64")) {
        (true, true) => "darwin-arm64",
        (true, false) => "darwin-x64",
        (false, true) => "linux-arm64",
        (false, false) => "linux-x64",
    }
}

/// Android cmdline-tools zip flavour.
pub fn android_tools_os() -> &'static str {
    if cfg!(target_os = "macos") { "mac" } else { "linux" }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_modern_java_version() {
        assert_eq!(parse_java_major("IMPLEMENTOR=\"x\"\nJAVA_VERSION=\"21.0.5\"\n"), Some(21));
        assert_eq!(parse_java_major("JAVA_VERSION=\"25\""), Some(25));
    }

    #[test]
    fn parses_legacy_java_version() {
        assert_eq!(parse_java_major("JAVA_VERSION=\"1.8.0_392\""), Some(8));
    }

    #[test]
    fn missing_version_is_none() {
        assert_eq!(parse_java_major("FOO=bar"), None);
    }

    #[test]
    fn prefers_21_then_17_over_newer() {
        assert!(java_score(Some(21)) > java_score(Some(17)));
        assert!(java_score(Some(17)) > java_score(Some(25)));
        assert!(java_score(Some(11)) > java_score(Some(25)));
        assert!(java_score(Some(25)) > java_score(None));
    }
}
