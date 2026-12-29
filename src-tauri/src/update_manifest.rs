//! Pure validation of signed update metadata and its owning GitHub release.
//!
//! The caller authenticates the raw manifest before deserializing it and verifies
//! the selected package's signature and checksum before installation.

use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Deserializer, de};
use std::collections::{BTreeMap, HashSet};

const DOWNLOADS: &str = "https://github.com/rkw6086/solar/releases/download";
const MAX_PACKAGE: u64 = 512 * 1024 * 1024;
const MAX_MANIFEST: u64 = 256 * 1024;
const MAX_NOTES: usize = 128 * 1024;
const MAX_SIGNATURE: usize = 4096;
const DESKTOP_PACKAGE_MARKER: &str = "<!-- solar-packages:v1 platforms=macos,windows,linux -->";
const MOBILE_MARKER: &str = "<!-- solar-mobile:v1 platforms=android,ios-simulator -->";
const ANDROID_MARKER: &str = "<!-- solar-mobile:v1 platforms=android -->";
const PLATFORMS: [(&str, &str); 4] = [
    ("darwin-aarch64", "aarch64.app.tar.gz"),
    ("windows-x86_64", "x64-setup.exe"),
    ("linux-x86_64", "x86_64.AppImage"),
    ("linux-x86_64-deb", "amd64.deb"),
];

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Manifest {
    pub schema: u32,
    pub channel: String,
    pub version: String,
    pub source_commit: String,
    pub artifact_identity: String,
    pub pub_date: String,
    pub notes: String,
    #[serde(deserialize_with = "unique_platforms")]
    pub platforms: BTreeMap<String, Package>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Package {
    pub url: String,
    pub signature: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub(crate) struct GithubRelease {
    pub id: u64,
    pub tag_name: String,
    pub target_commitish: String,
    pub body: Option<String>,
    pub draft: bool,
    pub prerelease: bool,
    pub assets: Vec<ReleaseAsset>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub(crate) struct ReleaseAsset {
    pub id: u64,
    pub name: String,
    pub size: u64,
    pub state: String,
    pub browser_download_url: String,
    pub digest: Option<String>,
}

fn unique_platforms<'de, D>(deserializer: D) -> Result<BTreeMap<String, Package>, D::Error>
where
    D: Deserializer<'de>,
{
    struct UniquePlatforms;

    impl<'de> de::Visitor<'de> for UniquePlatforms {
        type Value = BTreeMap<String, Package>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
            formatter.write_str("an object with unique update platforms")
        }

        fn visit_map<M>(self, mut map: M) -> Result<Self::Value, M::Error>
        where
            M: de::MapAccess<'de>,
        {
            let mut result = BTreeMap::new();
            while let Some((key, value)) = map.next_entry::<String, Package>()? {
                if result.insert(key, value).is_some() {
                    return Err(de::Error::custom("Duplicate update platform"));
                }
                if result.len() > PLATFORMS.len() {
                    return Err(de::Error::custom("Unexpected update platform"));
                }
            }
            Ok(result)
        }
    }

    deserializer.deserialize_map(UniquePlatforms)
}

fn lowercase_hex(value: &str, size: usize) -> bool {
    value.len() == size
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn supported_channel(channel: &str) -> Result<(), String> {
    match channel {
        "release" | "beta" => Ok(()),
        _ => Err("This build has no supported update channel.".into()),
    }
}

pub(crate) fn strict_version(value: &str) -> Result<semver::Version, String> {
    let version = semver::Version::parse(value)
        .map_err(|_| "The update version must be a bare major.minor.patch tag.".to_owned())?;
    if !version.pre.is_empty() || !version.build.is_empty() || version.to_string() != value {
        return Err("The update version must be a bare major.minor.patch tag.".into());
    }
    Ok(version)
}

pub(crate) fn is_newer(
    channel: &str,
    current_version: &str,
    current_commit: &str,
    remote_version: &str,
    remote_commit: &str,
) -> Result<bool, String> {
    supported_channel(channel)?;
    if channel == "release" {
        return Ok(strict_version(remote_version)? > strict_version(current_version)?);
    }
    if !lowercase_hex(current_commit, 40) || !lowercase_hex(remote_commit, 40) {
        return Err("Beta updates require complete source commit identities.".into());
    }
    Ok(current_commit != remote_commit)
}

pub(crate) fn manifest_names(identity: &str) -> (String, String) {
    (
        format!("Solar_Update_{identity}.json"),
        format!("Solar_Update_{identity}.sig"),
    )
}

fn payload_names(identity: &str) -> Vec<String> {
    [
        "aarch64.dmg",
        "x64-setup.exe",
        "amd64.deb",
        "x86_64.AppImage",
        "aarch64.app.tar.gz",
    ]
    .map(|suffix| format!("Solar_{identity}_{suffix}"))
    .into()
}

pub(crate) fn asset<'a>(
    release: &'a GithubRelease,
    name: &str,
) -> Result<&'a ReleaseAsset, String> {
    let mut matches = release.assets.iter().filter(|asset| asset.name == name);
    let selected = matches
        .next()
        .ok_or_else(|| "The release is missing a required update file.".to_owned())?;
    if matches.next().is_some() {
        return Err("The release has duplicate update files.".into());
    }
    Ok(selected)
}

/// Return (stable version, source commit, artifact identity). A beta's version
/// is authenticated later from its manifest, so the first element is empty.
pub(crate) fn validate_release(
    release: &GithubRelease,
    channel: &str,
) -> Result<(String, String, String), String> {
    supported_channel(channel)?;
    if release.id == 0
        || release.draft
        || release.assets.len() > 20
        || !lowercase_hex(&release.target_commitish, 40)
    {
        return Err("The update release is not a published, identifiable release.".into());
    }
    let body = release.body.as_deref().unwrap_or_default();
    if body.len() > MAX_MANIFEST as usize || body.contains("<!-- solar-beta-transition:") {
        return Err("The update release is incomplete or still publishing.".into());
    }
    let commit = release.target_commitish.clone();
    let (version, identity, marker, prefix, other) = if channel == "release" {
        strict_version(&release.tag_name)?;
        if release.prerelease {
            return Err("The release does not belong to the installed update channel.".into());
        }
        (
            release.tag_name.clone(),
            release.tag_name.clone(),
            format!(
                "<!-- solar-release:v1 tag={} commit={commit} -->",
                release.tag_name
            ),
            "<!-- solar-release:",
            "<!-- solar-beta:",
        )
    } else {
        if release.tag_name != "beta" || !release.prerelease {
            return Err("The release does not belong to the installed update channel.".into());
        }
        (
            String::new(),
            format!("beta_{commit}"),
            format!("<!-- solar-beta:v1 commit={commit} -->"),
            "<!-- solar-beta:",
            "<!-- solar-release:",
        )
    };
    if body.matches(prefix).count() != 1 || !body.contains(&marker) || body.contains(other) {
        return Err("The release source marker is missing or inconsistent.".into());
    }
    let payloads = payload_names(&identity);
    let android_payload = format!("Solar_{identity}_android-arm64.apk");
    let mobile_payloads = [
        android_payload.clone(),
        format!("Solar_{identity}_ios-simulator.zip"),
    ];
    let (json_name, signature_name) = manifest_names(&identity);
    let has_beta_mobile = channel == "beta" && release.assets.len() == 10;
    let has_android = channel == "release" && release.assets.len() == 9;
    let has_mobile = has_beta_mobile || has_android;
    let has_signed_updates = matches!(release.assets.len(), 8 | 9 | 10);
    let mut expected: HashSet<&str> = HashSet::new();
    match release.assets.len() {
        2 => {
            expected.insert(&payloads[0]);
        }
        5 => {
            expected.extend(payloads[..4].iter().map(String::as_str));
        }
        8 | 9 | 10 => {
            expected.extend(payloads.iter().map(String::as_str));
            expected.insert(&json_name);
            expected.insert(&signature_name);
        }
        _ => return Err("The release download inventory is incomplete.".into()),
    }
    if body.matches("<!-- solar-mobile:").count() != usize::from(has_mobile)
        || (has_beta_mobile
            && (!body.lines().any(|line| line == MOBILE_MARKER)
                || body.matches(DESKTOP_PACKAGE_MARKER).count() != 1))
        || (has_android
            && (!body.lines().any(|line| line == ANDROID_MARKER)
                || body.matches(DESKTOP_PACKAGE_MARKER).count() != 1))
        || (release.assets.len() == 9 && channel != "release")
        || (release.assets.len() == 10 && channel != "beta")
    {
        return Err("The release mobile download inventory is inconsistent.".into());
    }
    if has_beta_mobile {
        expected.extend(mobile_payloads.iter().map(String::as_str));
    }
    if has_android {
        expected.insert(&android_payload);
    }
    expected.insert("SHA256SUMS");
    let updater_marker =
        format!("<!-- solar-update:v1 manifest={json_name} signature={signature_name} -->");
    let marker_count = body.matches("<!-- solar-update:").count();
    if marker_count != usize::from(has_signed_updates)
        || (has_signed_updates && !body.contains(&updater_marker))
    {
        return Err("The release update metadata links are missing or inconsistent.".into());
    }
    let mut ids = HashSet::new();
    for item in &release.assets {
        let limit = if item.name == "SHA256SUMS" || item.name == signature_name {
            4096
        } else if item.name == json_name {
            MAX_MANIFEST
        } else {
            MAX_PACKAGE
        };
        if !expected.remove(item.name.as_str())
            || !ids.insert(item.id)
            || item.id == 0
            || item.state != "uploaded"
            || item.size == 0
            || item.size > limit
            || item.browser_download_url
                != format!("{DOWNLOADS}/{}/{}", release.tag_name, item.name)
            || item.digest.as_deref().is_some_and(|digest| {
                !digest
                    .strip_prefix("sha256:")
                    .is_some_and(|hash| lowercase_hex(hash, 64))
            })
        {
            return Err("The release download inventory is invalid or ambiguous.".into());
        }
    }
    if !expected.is_empty() {
        return Err("The release is missing required update files.".into());
    }
    Ok((version, commit, identity))
}

fn validate_signature_encoding(encoded: &str) -> Result<(), String> {
    if encoded.is_empty() || encoded.len() > MAX_SIGNATURE {
        return Err("The package update signature has an invalid size.".into());
    }
    let bytes = STANDARD
        .decode(encoded)
        .map_err(|_| "The package update signature is malformed.".to_owned())?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| "The package update signature is malformed.".to_owned())?;
    if !text.starts_with("untrusted comment:") || text.lines().count() != 4 {
        return Err("The package update signature is malformed.".into());
    }
    minisign_verify::Signature::decode(text)
        .map_err(|_| "The package update signature is malformed.".to_owned())?;
    Ok(())
}

pub(crate) fn validate_manifest(
    manifest: &Manifest,
    release: &GithubRelease,
    channel: &str,
    target: &str,
) -> Result<Package, String> {
    let (version, commit, identity) = validate_release(release, channel)?;
    if manifest.schema != 1
        || manifest.channel != channel
        || manifest.source_commit != commit
        || manifest.artifact_identity != identity
        || (channel == "release" && manifest.version != version)
        || manifest.notes.len() > MAX_NOTES
        || chrono::DateTime::parse_from_rfc3339(&manifest.pub_date).is_err()
    {
        return Err("The signed update metadata differs from its release.".into());
    }
    strict_version(&manifest.version)?;
    if !matches!(release.assets.len(), 8 | 9 | 10) {
        return Err("This release does not provide signed in-app updates.".into());
    }
    if manifest.platforms.len() != PLATFORMS.len()
        || manifest
            .platforms
            .keys()
            .any(|key| !PLATFORMS.iter().any(|(platform, _)| key == platform))
    {
        return Err("The signed update platform inventory is invalid.".into());
    }
    for (platform, suffix) in PLATFORMS {
        let package = manifest
            .platforms
            .get(platform)
            .ok_or_else(|| "The signed update is missing a supported platform.".to_owned())?;
        let name = format!("Solar_{identity}_{suffix}");
        let published = asset(release, &name)?;
        if package.url != format!("{DOWNLOADS}/{}/{name}", release.tag_name)
            || package.size == 0
            || package.size > MAX_PACKAGE
            || package.size != published.size
            || !lowercase_hex(&package.sha256, 64)
            || published
                .digest
                .as_ref()
                .is_some_and(|digest| *digest != format!("sha256:{}", package.sha256))
        {
            return Err("The signed update package differs from its release file.".into());
        }
        validate_signature_encoding(&package.signature)?;
    }
    manifest
        .platforms
        .get(target)
        .cloned()
        .ok_or_else(|| "No in-app update is available for this platform.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn encoded_signature() -> String {
        // Structurally valid synthetic signature. Cryptographic verification is
        // deliberately owned by the caller, not these metadata-only tests.
        let mut packet = [0u8; 74];
        packet[..2].copy_from_slice(b"ED");
        STANDARD.encode(format!(
            "untrusted comment: test\n{}\ntrusted comment: timestamp:1\n{}\n",
            STANDARD.encode(packet),
            STANDARD.encode([0u8; 64]),
        ))
    }

    fn fixture(channel: &str) -> (Manifest, GithubRelease) {
        let version = "1.10.0".to_owned();
        let commit = "a".repeat(40);
        let identity = if channel == "beta" {
            format!("beta_{commit}")
        } else {
            version.clone()
        };
        let tag = if channel == "beta" { "beta" } else { &version };
        let (manifest_name, signature_name) = manifest_names(&identity);
        let marker = if channel == "beta" {
            format!("<!-- solar-beta:v1 commit={commit} -->")
        } else {
            format!("<!-- solar-release:v1 tag={version} commit={commit} -->")
        };
        let mut names = payload_names(&identity);
        names.extend([
            "SHA256SUMS".into(),
            manifest_name.clone(),
            signature_name.clone(),
        ]);
        let assets = names
            .iter()
            .enumerate()
            .map(|(index, name)| ReleaseAsset {
                id: index as u64 + 1,
                name: name.clone(),
                size: 512,
                state: "uploaded".into(),
                browser_download_url: format!("{DOWNLOADS}/{tag}/{name}"),
                digest: Some(format!("sha256:{}", "b".repeat(64))),
            })
            .collect();
        let release = GithubRelease {
            id: 42,
            tag_name: tag.into(),
            target_commitish: commit.clone(),
            body: Some(format!(
                "Release notes.\n{marker}\n<!-- solar-update:v1 manifest={manifest_name} signature={signature_name} -->"
            )),
            draft: false,
            prerelease: channel == "beta",
            assets,
        };
        let platforms = PLATFORMS
            .iter()
            .map(|(platform, suffix)| {
                (
                    (*platform).into(),
                    Package {
                        url: format!("{DOWNLOADS}/{tag}/Solar_{identity}_{suffix}"),
                        signature: encoded_signature(),
                        size: 512,
                        sha256: "b".repeat(64),
                    },
                )
            })
            .collect();
        let manifest = Manifest {
            schema: 1,
            channel: channel.into(),
            version,
            source_commit: commit,
            artifact_identity: identity,
            pub_date: "2026-11-30T12:00:00Z".into(),
            notes: "New release.".into(),
            platforms,
        };
        (manifest, release)
    }

    fn add_mobile_downloads(manifest: &Manifest, release: &mut GithubRelease) {
        let identity = &manifest.artifact_identity;
        for suffix in ["android-arm64.apk", "ios-simulator.zip"] {
            let name = format!("Solar_{identity}_{suffix}");
            release.assets.push(ReleaseAsset {
                id: release.assets.len() as u64 + 1,
                browser_download_url: format!("{DOWNLOADS}/{}/{name}", release.tag_name),
                name,
                size: 512,
                state: "uploaded".into(),
                digest: Some(format!("sha256:{}", "b".repeat(64))),
            });
        }
        release
            .body
            .as_mut()
            .unwrap()
            .push_str(&format!("\n{DESKTOP_PACKAGE_MARKER}\n{MOBILE_MARKER}"));
    }

    fn add_android_download(manifest: &Manifest, release: &mut GithubRelease) {
        let identity = &manifest.artifact_identity;
        let name = format!("Solar_{identity}_android-arm64.apk");
        release.assets.push(ReleaseAsset {
            id: release.assets.len() as u64 + 1,
            browser_download_url: format!("{DOWNLOADS}/{}/{name}", release.tag_name),
            name,
            size: 512,
            state: "uploaded".into(),
            digest: Some(format!("sha256:{}", "b".repeat(64))),
        });
        release
            .body
            .as_mut()
            .unwrap()
            .push_str(&format!("\n{DESKTOP_PACKAGE_MARKER}\n{ANDROID_MARKER}"));
    }

    #[test]
    fn stable_updates_require_a_greater_numeric_version() {
        assert!(is_newer("release", "1.2.0", "", "1.10.0", "").unwrap());
        assert!(!is_newer("release", "1.10.0", "", "1.2.0", "").unwrap());
        assert!(!is_newer("release", "1.10.0", "", "1.10.0", "").unwrap());
        for invalid in ["v1.2.0", "01.2.0", "1.2", "1.2.0-beta", "1.2.0+build"] {
            assert!(strict_version(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn beta_updates_compare_only_complete_commit_identities() {
        let before = "a".repeat(40);
        let after = "b".repeat(40);
        assert!(is_newer("beta", "2.0.0", &before, "1.0.0", &after).unwrap());
        assert!(!is_newer("beta", "1.0.0", &before, "2.0.0", &before).unwrap());
        assert!(is_newer("beta", "1.0.0", "unknown", "1.0.0", &after).is_err());
        assert!(is_newer("preview", "1.0.0", &before, "2.0.0", &after).is_err());
    }

    #[test]
    fn complete_owned_updates_validate_for_each_channel_and_platform() {
        for channel in ["release", "beta"] {
            let (manifest, release) = fixture(channel);
            for (platform, _) in PLATFORMS {
                assert_eq!(
                    validate_manifest(&manifest, &release, channel, platform).unwrap(),
                    manifest.platforms[platform]
                );
            }
            assert!(validate_manifest(&manifest, &release, channel, "linux-aarch64").is_err());
            let wrong_channel = if channel == "release" {
                "beta"
            } else {
                "release"
            };
            assert!(
                validate_manifest(&manifest, &release, wrong_channel, "darwin-aarch64").is_err()
            );
        }
    }

    #[test]
    fn mobile_beta_downloads_preserve_the_four_signed_desktop_updates() {
        let (manifest, mut release) = fixture("beta");
        add_mobile_downloads(&manifest, &mut release);
        for (platform, _) in PLATFORMS {
            assert_eq!(
                validate_manifest(&manifest, &release, "beta", platform).unwrap(),
                manifest.platforms[platform]
            );
        }
        assert!(validate_manifest(&manifest, &release, "beta", "android-arm64").is_err());

        let mut manifest = manifest;
        manifest.platforms.get_mut("windows-x86_64").unwrap().size += 1;
        assert!(validate_manifest(&manifest, &release, "beta", "darwin-aarch64").is_err());
    }

    #[test]
    fn mobile_beta_downloads_require_both_exact_assets_and_the_mobile_marker() {
        let (manifest, mut release) = fixture("beta");
        add_mobile_downloads(&manifest, &mut release);
        let mut cases = vec![];

        let mut partial = release.clone();
        partial.assets.pop();
        cases.push(("partial set", partial));

        let mut unknown = release.clone();
        unknown.assets[8].name = "another-app.apk".into();
        cases.push(("foreign file", unknown));

        let mut duplicate = release.clone();
        duplicate.assets[9].id = duplicate.assets[8].id;
        cases.push(("duplicate id", duplicate));

        let mut redirect = release.clone();
        redirect.assets[8].browser_download_url = "https://example.com/solar.apk".into();
        cases.push(("foreign URL", redirect));

        let mut unmarked = release.clone();
        unmarked.body = unmarked.body.map(|body| body.replace(MOBILE_MARKER, ""));
        cases.push(("missing marker", unmarked));

        let mut repeated = release.clone();
        repeated.body.as_mut().unwrap().push_str(MOBILE_MARKER);
        cases.push(("duplicate marker", repeated));

        let mut quoted = release.clone();
        quoted.body = quoted
            .body
            .map(|body| body.replace(MOBILE_MARKER, &format!("> {MOBILE_MARKER}")));
        cases.push(("quoted marker", quoted));

        let mut missing_desktop_marker = release.clone();
        missing_desktop_marker.body = missing_desktop_marker
            .body
            .map(|body| body.replace(DESKTOP_PACKAGE_MARKER, ""));
        cases.push(("missing desktop marker", missing_desktop_marker));

        let mut unsigned = release.clone();
        unsigned.body = unsigned.body.map(|body| {
            body.lines()
                .filter(|line| !line.starts_with("<!-- solar-update:"))
                .collect::<Vec<_>>()
                .join("\n")
        });
        cases.push(("missing signed update marker", unsigned));

        for (name, invalid) in cases {
            assert!(validate_release(&invalid, "beta").is_err(), "{name}");
        }

        let (stable_manifest, mut stable) = fixture("release");
        add_mobile_downloads(&stable_manifest, &mut stable);
        assert!(validate_release(&stable, "release").is_err());
    }

    #[test]
    fn android_stable_downloads_preserve_the_four_signed_desktop_updates() {
        let (manifest, mut release) = fixture("release");
        add_android_download(&manifest, &mut release);
        for (platform, _) in PLATFORMS {
            assert_eq!(
                validate_manifest(&manifest, &release, "release", platform).unwrap(),
                manifest.platforms[platform]
            );
        }
        assert!(validate_manifest(&manifest, &release, "release", "android-arm64").is_err());

        let mut missing = release.clone();
        missing.assets.pop();
        assert!(validate_release(&missing, "release").is_err());

        let mut unmarked = release.clone();
        unmarked.body = unmarked.body.map(|body| body.replace(ANDROID_MARKER, ""));
        assert!(validate_release(&unmarked, "release").is_err());

        let mut beta_marker = release.clone();
        beta_marker.body = beta_marker
            .body
            .map(|body| body.replace(ANDROID_MARKER, MOBILE_MARKER));
        assert!(validate_release(&beta_marker, "release").is_err());
    }

    #[test]
    fn legacy_releases_can_be_compared_but_cannot_install_without_signed_metadata() {
        for legacy_size in [2, 5] {
            let (manifest, mut release) = fixture("release");
            release.assets.retain(|item| {
                item.name == "SHA256SUMS"
                    || item.name.ends_with(".dmg")
                    || (legacy_size == 5
                        && [".exe", ".deb", ".AppImage"]
                            .iter()
                            .any(|suffix| item.name.ends_with(suffix)))
            });
            release
                .body
                .as_mut()
                .unwrap()
                .truncate("Release notes.\n".len());
            release.body.as_mut().unwrap().push_str(&format!(
                "<!-- solar-release:v1 tag={} commit={} -->",
                release.tag_name, release.target_commitish
            ));
            assert_eq!(release.assets.len(), legacy_size);
            assert!(validate_release(&release, "release").is_ok());
            assert!(validate_manifest(&manifest, &release, "release", "darwin-aarch64").is_err());
        }
    }

    #[test]
    fn missing_duplicate_foreign_or_moved_release_files_are_rejected() {
        for mutation in 0..8 {
            let (_, mut release) = fixture("release");
            match mutation {
                0 => {
                    release.assets.pop();
                }
                1 => {
                    release.assets[1] = release.assets[0].clone();
                }
                2 => {
                    release.assets[0]
                        .browser_download_url
                        .push_str("?download=1");
                }
                3 => {
                    release.assets[0].browser_download_url = "https://example.com/payload".into();
                }
                4 => {
                    release.assets[0].size = MAX_PACKAGE + 1;
                }
                5 => {
                    release.draft = true;
                }
                6 => {
                    release
                        .body
                        .as_mut()
                        .unwrap()
                        .push_str("\n<!-- solar-beta-transition: pending -->");
                }
                _ => {
                    release.target_commitish = "c".repeat(40);
                }
            }
            assert!(
                validate_release(&release, "release").is_err(),
                "mutation {mutation}"
            );
        }
    }

    #[test]
    fn signed_payload_metadata_must_match_every_release_asset() {
        for mutation in 0..10 {
            let (mut manifest, release) = fixture("release");
            match mutation {
                0 => manifest.platforms.get_mut("windows-x86_64").unwrap().size += 1,
                1 => manifest.platforms.get_mut("windows-x86_64").unwrap().sha256 = "c".repeat(64),
                2 => manifest
                    .platforms
                    .get_mut("windows-x86_64")
                    .unwrap()
                    .url
                    .push_str("?token=x"),
                3 => {
                    manifest
                        .platforms
                        .get_mut("windows-x86_64")
                        .unwrap()
                        .signature = STANDARD.encode("invalid")
                }
                4 => {
                    manifest.platforms.remove("linux-x86_64");
                }
                5 => manifest.source_commit = "c".repeat(40),
                6 => manifest.version = "1.10.1".into(),
                7 => manifest.pub_date = "yesterday".into(),
                8 => manifest.notes = "x".repeat(MAX_NOTES + 1),
                _ => manifest.schema = 2,
            }
            // Even the unselected Windows payload must validate before offering
            // the Mac update: the manifest represents one complete release.
            assert!(
                validate_manifest(&manifest, &release, "release", "darwin-aarch64").is_err(),
                "mutation {mutation}"
            );
        }
    }

    #[test]
    fn missing_github_digest_still_uses_the_authenticated_manifest_hash() {
        let (manifest, mut release) = fixture("release");
        for item in &mut release.assets {
            item.digest = None;
        }
        assert!(validate_manifest(&manifest, &release, "release", "darwin-aarch64").is_ok());
    }

    #[test]
    fn duplicate_json_fields_and_platforms_cannot_be_silently_overwritten() {
        let package = json!({
            "url": "example", "signature": "example", "size": 1, "sha256": "example"
        });
        let base = format!(
            "{{\"schema\":1,\"channel\":\"beta\",\"version\":\"1.0.0\",\"source_commit\":\"{}\",\"artifact_identity\":\"beta_{}\",\"pub_date\":\"2026-11-30T00:00:00Z\",\"notes\":\"x\",\"platforms\":{{\"darwin-aarch64\":{package}}}}}",
            "a".repeat(40),
            "a".repeat(40)
        );
        assert!(serde_json::from_str::<Manifest>(&base).is_ok());
        let duplicate_platform = base.replace(
            "\"platforms\":{",
            &format!("\"platforms\":{{\"darwin-aarch64\":{package},"),
        );
        assert!(serde_json::from_str::<Manifest>(&duplicate_platform).is_err());
        let duplicate = base.replace("\"schema\":1", "\"schema\":1,\"schema\":1");
        assert!(serde_json::from_str::<Manifest>(&duplicate).is_err());
        let unknown = base.replace("\"schema\":1", "\"unknown\":1,\"schema\":1");
        assert!(serde_json::from_str::<Manifest>(&unknown).is_err());
    }
}
