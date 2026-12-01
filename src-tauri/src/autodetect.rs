use crate::platform;
use crate::settings::AppSettings;
use std::path::{Path, PathBuf};

/// Detect as many settings as possible from the environment.
/// Returns a partial AppSettings — only fields that were confidently found are set.
pub fn autodetect() -> AppSettings {
    let mut s = AppSettings::default();

    s.android_sdk_path = find_android_sdk();
    s.gradle_home = find_gradle_home();
    s.java_home = find_java_home();
    s.node_path = find_binary("node");
    s.cordova_path = find_cordova();
    s.build_tools_version = find_build_tools_version(&s.android_sdk_path);
    s.output_dir = default_output_dir();
    s.renpy_sdk_path = find_renpy_sdk();

    s
}

fn find_android_sdk() -> String {
    // 1. Env vars
    for var in &["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Ok(v) = std::env::var(var) {
            if !v.is_empty() && Path::new(&v).is_dir() {
                return v;
            }
        }
    }
    // 2. Common locations
    let home = home_dir();
    let candidates = [
        format!("{home}/Library/Android/sdk"), // Android Studio default on macOS
        format!("{home}/Android/Sdk"),
        format!("{home}/android-sdk"),
        format!("{home}/.android/sdk"),
        "/opt/android-sdk".into(),
    ];
    candidates
        .iter()
        .find(|p| Path::new(p.as_str()).is_dir())
        .cloned()
        .unwrap_or_default()
}

fn find_gradle_home() -> String {
    if let Ok(v) = std::env::var("GRADLE_HOME") {
        if !v.is_empty() && Path::new(&v).is_dir() {
            return v;
        }
    }
    // Scan ~/gradle/ for highest version
    let home = home_dir();
    let dir = PathBuf::from(&home).join("gradle");
    if let Ok(entries) = std::fs::read_dir(&dir) {
        let mut versions: Vec<String> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                if e.path().is_dir() && name.starts_with("gradle-") {
                    Some(name)
                } else {
                    None
                }
            })
            .collect();
        // Sort descending so highest version comes first
        versions.sort_by(|a, b| b.cmp(a));
        if let Some(v) = versions.first() {
            return dir.join(v).to_string_lossy().into_owned();
        }
    }
    // Gradle wrapper cache
    let wrapper_dir = PathBuf::from(&home).join(".gradle/wrapper/dists");
    if let Ok(entries) = std::fs::read_dir(&wrapper_dir) {
        let mut versions: Vec<String> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                if e.path().is_dir() && name.starts_with("gradle-") && name.ends_with("-bin") {
                    Some(name)
                } else {
                    None
                }
            })
            .collect();
        versions.sort_by(|a, b| b.cmp(a));
        if let Some(dist_name) = versions.first() {
            // The actual gradle home is one level deeper
            let dist_path = wrapper_dir.join(dist_name);
            if let Ok(hash_entries) = std::fs::read_dir(&dist_path) {
                for hash_entry in hash_entries.flatten() {
                    let gradle_home = hash_entry.path().join(dist_name.trim_end_matches("-bin"));
                    if gradle_home.is_dir() {
                        return gradle_home.to_string_lossy().into_owned();
                    }
                }
            }
        }
    }
    String::new()
}

fn find_java_home() -> String {
    if let Ok(v) = std::env::var("JAVA_HOME") {
        if !v.is_empty() && Path::new(&v).is_dir() {
            return v;
        }
    }
    // macOS registry of installed JDKs (ignores the /usr/bin/java stub)
    #[cfg(target_os = "macos")]
    for args in [&["-v", "21"][..], &["-v", "17"][..], &[][..]] {
        if let Ok(out) = std::process::Command::new("/usr/libexec/java_home").args(args).output() {
            let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if out.status.success() && !p.is_empty() && Path::new(&p).join("bin/java").exists() {
                return p;
            }
        }
    }
    // Known install locations, ranked (prefer 21 — Gradle 8.7 rejects Java 22+ class files)
    if let Some(jdk) = platform::best_jdk() {
        return jdk.to_string_lossy().into_owned();
    }
    // Derive from `java` on PATH (skip the macOS /usr/bin stub)
    if let Ok(java_path) = which::which("java") {
        let resolved = std::fs::canonicalize(&java_path).unwrap_or(java_path);
        if let Some(java_home) = resolved.parent().and_then(|b| b.parent()) {
            if java_home != Path::new("/usr") && java_home.join("bin/java").exists() {
                return java_home.to_string_lossy().into_owned();
            }
        }
    }
    String::new()
}

fn find_binary(name: &str) -> String {
    which::which(name)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn find_cordova() -> String {
    let home = home_dir();
    let candidates = [
        format!("{home}/.npm-global/bin/cordova"),
        format!("{home}/.local/bin/cordova"),
        format!("{home}/nodejs/bin/cordova"),
        "/opt/homebrew/bin/cordova".to_string(),
        "/usr/local/bin/cordova".to_string(),
        "/usr/bin/cordova".to_string(),
    ];
    candidates
        .iter()
        .find(|p| Path::new(p.as_str()).is_file())
        .cloned()
        .or_else(|| which::which("cordova").ok().map(|p| p.to_string_lossy().into_owned()))
        .unwrap_or_default()
}

fn find_build_tools_version(sdk_path: &str) -> String {
    if sdk_path.is_empty() {
        return "34.0.0".into();
    }
    let bt_dir = Path::new(sdk_path).join("build-tools");
    if let Ok(entries) = std::fs::read_dir(&bt_dir) {
        let mut versions: Vec<String> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                if e.path().is_dir() { Some(name) } else { None }
            })
            .collect();
        // Semver-ish sort descending: prefer 34.x over 35+ for compatibility
        versions.sort_by(|a, b| b.cmp(a));
        // Prefer 34.x for apksigner compatibility
        if let Some(v34) = versions.iter().find(|v| v.starts_with("34.")) {
            return v34.clone();
        }
        if let Some(v) = versions.first() {
            return v.clone();
        }
    }
    "34.0.0".into()
}

fn default_output_dir() -> String {
    let home = home_dir();
    let downloads = format!("{home}/Downloads");
    if Path::new(&downloads).is_dir() {
        downloads
    } else {
        home
    }
}

fn find_renpy_sdk() -> String {
    let home = home_dir();
    // Glob ~/renpy-*/ for the newest version
    if let Ok(entries) = std::fs::read_dir(&home) {
        let mut sdks: Vec<String> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                let path = e.path();
                if name.starts_with("renpy-") && path.is_dir() && path.join("renpy.sh").exists() {
                    Some(path.to_string_lossy().into_owned())
                } else {
                    None
                }
            })
            .collect();
        sdks.sort_by(|a, b| b.cmp(a)); // newest version first
        if let Some(sdk) = sdks.first() {
            return sdk.clone();
        }
    }
    // Common install paths
    let candidates = [
        format!("{home}/.local/share/renpy"),
        "/opt/renpy".into(),
    ];
    candidates
        .iter()
        .find(|p| Path::new(p.as_str()).join("renpy.sh").exists())
        .cloned()
        .or_else(|| {
            which::which("renpy")
                .ok()
                .and_then(|p| p.parent().map(|d| d.to_string_lossy().into_owned()))
        })
        .unwrap_or_default()
}

fn home_dir() -> String {
    platform::home_dir()
}
