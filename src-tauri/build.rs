fn main() {
    #[cfg(feature = "relay-mobile")]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("ios") {
        println!("cargo:rerun-if-changed=mobile/ios/SecretDownload.m");
        // Xcode links Solar's static archive. Keep framework autolinking
        // information in the Objective-C object for that final link.
        cc::Build::new()
            .file("mobile/ios/SecretDownload.m")
            .flags(["-fobjc-arc", "-fblocks", "-fmodules"])
            .compile("solar_secret_download");
        println!("cargo:rustc-link-lib=framework=UniformTypeIdentifiers");
        println!("cargo:rerun-if-changed=mobile/ios/SystemBars.m");
        cc::Build::new()
            .file("mobile/ios/SystemBars.m")
            .flags(["-fobjc-arc", "-fblocks", "-fmodules"])
            .compile("solar_system_bars");
        println!("cargo:rustc-link-lib=framework=UIKit");
    }
    println!("cargo:rerun-if-env-changed=SOLAR_BUILD_CHANNEL");
    let channel = std::env::var("SOLAR_BUILD_CHANNEL").unwrap_or_else(|_| "development".into());
    println!("cargo:rustc-env=SOLAR_BUILD_CHANNEL={channel}");
    println!("cargo:rerun-if-env-changed=SOLAR_SOURCE_COMMIT");
    println!("cargo:rerun-if-env-changed=SOLAR_SOURCE_MODIFIED");
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap();
    for path in [".git/HEAD", ".git/index", ".git/refs/heads"] {
        println!("cargo:rerun-if-changed={}", root.join(path).display());
    }
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .output()
            .ok()
            .filter(|output| output.status.success())
            .and_then(|output| String::from_utf8(output.stdout).ok())
            .map(|value| value.trim().to_owned())
    };
    if let Some(commit) = std::env::var("SOLAR_SOURCE_COMMIT")
        .ok()
        .or_else(|| git(&["rev-parse", "HEAD"]))
    {
        println!("cargo:rustc-env=SOLAR_SOURCE_COMMIT={commit}");
        // Commit hashes have no chronological ordering. Only advertise automatic
        // update offers for ancestors of this exact desktop build.
        if matches!(channel.as_str(), "beta" | "release")
            && git(&["rev-parse", "HEAD"]).as_deref() == Some(&commit)
            && let Some(history) = git(&["rev-list", "--max-count=256", "--skip=1", "HEAD"])
        {
            let ancestors = history
                .lines()
                .filter(|line| line.len() == 40 && line.bytes().all(|c| c.is_ascii_hexdigit()))
                .collect::<Vec<_>>()
                .join(" ");
            println!("cargo:rustc-env=SOLAR_ANCESTOR_COMMITS={ancestors}");
        }
    }
    if let Some(modified) = std::env::var("SOLAR_SOURCE_MODIFIED")
        .ok()
        .or_else(|| git(&["status", "--porcelain"]).map(|value| (!value.is_empty()).to_string()))
    {
        println!("cargo:rustc-env=SOLAR_SOURCE_MODIFIED={modified}");
    }
    #[cfg(any(feature = "desktop", feature = "relay-mobile"))]
    tauri_build::build();
}
