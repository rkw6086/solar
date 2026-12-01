//! Disposable updater fixtures. No production signing key or installed app is used.

use std::{path::Path, process::Command};

/// Sign arbitrary test metadata or packages with a fresh, throwaway key.
/// The CLI's output can contain the private key, so it must never enter test logs.
pub(crate) fn sign_fixture(bytes: &[u8], version: &str) -> (String, String) {
    let temporary = tempfile::tempdir().unwrap();
    let key = temporary.path().join("fixture.key");
    let payload = temporary.path().join("fixture.payload");
    std::fs::write(&payload, bytes).unwrap();
    let cli =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../node_modules/@tauri-apps/cli/tauri.js");
    let mut generate = signer(&cli);
    generate
        .args([
            "signer",
            "generate",
            "--ci",
            "--password",
            "",
            "--write-keys",
        ])
        .arg(&key);
    run_signer(&mut generate);
    let mut sign = signer(&cli);
    sign.args(["signer", "sign", "--private-key-path"])
        .arg(&key)
        .args(["--password", "", "--app-version", version])
        .arg(&payload);
    run_signer(&mut sign);
    (
        std::fs::read_to_string(key.with_extension("key.pub"))
            .unwrap()
            .trim()
            .to_owned(),
        std::fs::read_to_string(payload.with_extension("payload.sig"))
            .unwrap()
            .trim()
            .to_owned(),
    )
}

fn signer(cli: &Path) -> Command {
    let mut command = Command::new("node");
    command.arg(cli).env("CI", "true");
    // Never let a developer's or runner's real signing identity enter fixtures.
    for name in [
        "TAURI_SIGNING_PRIVATE_KEY",
        "TAURI_SIGNING_PRIVATE_KEY_PATH",
        "TAURI_SIGNING_PRIVATE_KEY_PASSWORD",
        "SOLAR_UPDATE_SIGNING_KEY",
        "SOLAR_UPDATE_SIGNING_PASSWORD",
        "GITHUB_TOKEN",
        "GH_TOKEN",
    ] {
        command.env_remove(name);
    }
    command
}

fn run_signer(command: &mut Command) {
    let output = command.output().expect("start disposable fixture signer");
    assert!(
        output.status.success(),
        "disposable fixture signer failed with {} (output withheld)",
        output.status
    );
}

#[cfg(target_os = "macos")]
mod macos {
    use super::sign_fixture;
    use std::{
        fs,
        os::unix::fs::PermissionsExt,
        path::Path,
        process::{Command, Stdio},
        thread,
        time::{Duration, Instant},
    };
    use tauri::{
        Manager,
        test::{mock_builder, mock_context, noop_assets},
    };
    use tauri_plugin_updater::UpdaterExt;

    const CHILD_ROOT: &str = "SOLAR_NATIVE_UPDATER_FIXTURE_ROOT";
    const OWNERSHIP_MARKER: &str = "Solar disposable updater fixture v1\n";
    const RELAUNCH_MARKER: &str = "Solar fixture version 2.0.0 relaunched\n";

    fn run(command: &mut Command, description: &str) {
        let output = command.output().expect(description);
        assert!(
            output.status.success(),
            "{description}: {}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn write_plist(app: &Path, identifier: &str, executable: &str, version: &str) {
        fs::write(
            app.join("Contents/Info.plist"),
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
                 <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
                 <plist version=\"1.0\"><dict>\
                 <key>CFBundleIdentifier</key><string>{identifier}</string>\
                 <key>CFBundleName</key><string>Solar Updater Fixture</string>\
                 <key>CFBundlePackageType</key><string>APPL</string>\
                 <key>CFBundleExecutable</key><string>{executable}</string>\
                 <key>CFBundleVersion</key><string>{version}</string>\
                 <key>CFBundleShortVersionString</key><string>{version}</string>\
                 <key>LSBackgroundOnly</key><true/>\
                 </dict></plist>\n"
            ),
        )
        .unwrap();
    }

    fn verify_bundle(app: &Path) {
        run(
            Command::new("/usr/bin/codesign")
                .args(["--verify", "--deep", "--strict"])
                .arg(app),
            "verify disposable app signature",
        );
    }

    fn sign_bundle(app: &Path) {
        run(
            Command::new("/usr/bin/codesign")
                .args(["--force", "--deep", "--sign", "-", "--timestamp=none"])
                .arg(app),
            "ad-hoc sign disposable app",
        );
        verify_bundle(app);
    }

    fn child_install_and_restart(root: &Path) -> ! {
        assert_eq!(
            fs::read_to_string(root.join("OWNED-FIXTURE")).unwrap(),
            OWNERSHIP_MARKER
        );
        assert!(
            root.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("solar-updater-native-")
        );
        let app_path = root.join("installed/Solar.app");
        let actual_executable = tauri::utils::platform::current_exe().unwrap();
        assert_eq!(actual_executable, app_path.join("Contents/MacOS/solar"));
        let public_key = fs::read_to_string(root.join("fixture.pub")).unwrap();
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let mut context = mock_context(noop_assets());
        context
            .config_mut()
            .plugins
            .0
            .insert("updater".into(), config["plugins"]["updater"].clone());
        let app = mock_builder()
            .plugin(
                tauri_plugin_updater::Builder::new()
                    .pubkey(public_key)
                    .build(),
            )
            .build(context)
            .unwrap();
        // Do not inject executable_path: the cached starting binary must resolve
        // correctly for a real running executable inside a bundle.
        let updater = crate::updates::prepare_updater(
            app.updater_builder(),
            "https://github.com/rkw6086/solar/releases/download/2.0.0/Solar_Update_2.0.0.json",
            "darwin-aarch64",
        )
        .unwrap();
        let metadata: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join("manifest.json")).unwrap()).unwrap();
        let update = updater.restore_update(metadata).unwrap().unwrap();
        let bytes = fs::read(root.join("replacement.app.tar.gz")).unwrap();
        let mut corrupted = bytes.clone();
        corrupted[0] ^= 1;
        assert!(
            update.install(&corrupted).is_err(),
            "corrupted package was installed"
        );
        assert_eq!(
            fs::read_to_string(app_path.join("Contents/Resources/old-version.txt")).unwrap(),
            "version one\n"
        );
        update.verify(&bytes).unwrap();
        update.install(&bytes).unwrap();
        assert!(!app_path.join("Contents/Resources/old-version.txt").exists());
        assert!(!app_path.join("Contents/MacOS/solar").exists());
        assert_eq!(
            fs::read_to_string(app_path.join("Contents/Resources/new-version.txt")).unwrap(),
            "version two\n"
        );
        assert_eq!(
            fs::metadata(&app_path).unwrap().permissions().mode() & 0o777,
            0o755
        );
        verify_bundle(&app_path);
        assert_eq!(
            fs::read_to_string(root.join(".solar/config.toml")).unwrap(),
            "[fixture]\nkeep = true\n"
        );
        assert_eq!(
            fs::read_to_string(root.join(".solar/orbits/example/history.txt")).unwrap(),
            "keep conversations\n"
        );
        // This calls the same native relaunch mechanism Solar uses. On macOS it
        // launches the replacement bundle through /usr/bin/open, using its new
        // CFBundleExecutable, and exits this old process.
        tauri::process::restart(&app.env())
    }

    #[test]
    fn native_macos_signed_update_installs_and_relaunches_without_touching_user_data() {
        if let Some(root) = std::env::var_os(CHILD_ROOT) {
            child_install_and_restart(Path::new(&root));
        }
        let temporary = tempfile::Builder::new()
            .prefix("solar-updater-native-")
            .tempdir()
            .unwrap();
        // macOS /var is a symlink. Launch through its canonical path without
        // disabling Tauri's normal starting-binary protections.
        let root = temporary.path().canonicalize().unwrap();
        fs::write(root.join("OWNED-FIXTURE"), OWNERSHIP_MARKER).unwrap();
        let old_app = root.join("installed/Solar.app");
        let new_app = root.join("staged/Solar.app");
        for app in [&old_app, &new_app] {
            fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
            fs::create_dir_all(app.join("Contents/Resources")).unwrap();
        }
        fs::create_dir_all(root.join(".solar/orbits/example")).unwrap();
        fs::write(root.join(".solar/config.toml"), "[fixture]\nkeep = true\n").unwrap();
        fs::write(
            root.join(".solar/orbits/example/history.txt"),
            "keep conversations\n",
        )
        .unwrap();
        let executable = old_app.join("Contents/MacOS/solar");
        fs::copy(std::env::current_exe().unwrap(), &executable).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
        let identifier = format!(
            "net.ryserve.solar.updater-fixture.x{}",
            uuid::Uuid::new_v4().simple()
        );
        write_plist(&old_app, &identifier, "solar", "1.0.0");
        write_plist(&new_app, &identifier, "solar-next", "2.0.0");
        fs::write(
            old_app.join("Contents/Resources/old-version.txt"),
            "version one\n",
        )
        .unwrap();
        fs::write(
            new_app.join("Contents/Resources/new-version.txt"),
            "version two\n",
        )
        .unwrap();
        let marker = root.join("replacement-ran.txt");
        let source = root.join("replacement.c");
        fs::write(&source, format!(
            "#include <stdio.h>\nint main(void) {{ FILE *file = fopen({}, \"w\"); if (!file) return 17; fputs({}, file); return fclose(file) == 0 ? 0 : 18; }}\n",
            serde_json::to_string(&marker.to_string_lossy()).unwrap(),
            serde_json::to_string(RELAUNCH_MARKER).unwrap(),
        )).unwrap();
        run(
            Command::new("/usr/bin/cc")
                .arg(&source)
                .arg("-o")
                .arg(new_app.join("Contents/MacOS/solar-next")),
            "compile disposable replacement",
        );
        sign_bundle(&old_app);
        sign_bundle(&new_app);
        let package = root.join("replacement.app.tar.gz");
        run(
            Command::new("/usr/bin/tar")
                .env("COPYFILE_DISABLE", "1")
                .args(["-czf"])
                .arg(&package)
                .arg("-C")
                .arg(root.join("staged"))
                .arg("Solar.app"),
            "archive disposable replacement",
        );
        let (public_key, signature) = sign_fixture(&fs::read(&package).unwrap(), "2.0.0");
        fs::write(root.join("fixture.pub"), public_key).unwrap();
        fs::write(root.join("manifest.json"), serde_json::to_vec(&serde_json::json!({
            "version": "2.0.0", "notes": "Disposable signed native installation fixture",
            "platforms": { "darwin-aarch64": { "url": "https://github.com/rkw6086/solar/releases/download/2.0.0/Solar_2.0.0_aarch64.app.tar.gz", "signature": signature } }
        })).unwrap()).unwrap();
        let log = fs::File::create(root.join("child-test.log")).unwrap();
        let mut child = Command::new(&executable)
            .args(["updater_install_tests::macos::native_macos_signed_update_installs_and_relaunches_without_touching_user_data", "--exact", "--nocapture"])
            .env(CHILD_ROOT, &root)
            .stdin(Stdio::null())
            .stdout(Stdio::from(log.try_clone().unwrap()))
            .stderr(Stdio::from(log))
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(45);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!(
                    "native updater fixture timed out: {}",
                    fs::read_to_string(root.join("child-test.log")).unwrap()
                );
            }
            thread::sleep(Duration::from_millis(25));
        };
        assert!(
            status.success(),
            "native updater child failed: {}",
            fs::read_to_string(root.join("child-test.log")).unwrap()
        );
        let deadline = Instant::now() + Duration::from_secs(15);
        while !marker.is_file() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(25));
        }
        assert_eq!(
            fs::read_to_string(&marker).expect("replacement app must relaunch"),
            RELAUNCH_MARKER
        );
        verify_bundle(&old_app);
        assert_eq!(
            fs::read_to_string(root.join(".solar/config.toml")).unwrap(),
            "[fixture]\nkeep = true\n"
        );
        assert_eq!(
            fs::read_to_string(root.join(".solar/orbits/example/history.txt")).unwrap(),
            "keep conversations\n"
        );
    }
}
