"""Signed Tauri update metadata shared by publication and retention checks."""
from __future__ import annotations

import base64
from datetime import datetime
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

from release_packages import MAX_ASSET_BYTES, payload_names, update_names

ROOT = Path(__file__).resolve().parents[2]
MAX_MANIFEST = 192 * 1024
MAX_SIGNATURE = 2048
UPDATE_MARKER = re.compile(r"<!-- solar-update:v1 manifest=(Solar_Update_[A-Za-z0-9_.-]+\.json) signature=(Solar_Update_[A-Za-z0-9_.-]+\.sig) -->")
PLATFORMS = {"darwin-aarch64": 4, "windows-x86_64": 1,
             "linux-x86_64": 3, "linux-x86_64-deb": 2}


class UpdateError(Exception):
    pass


def identity_for(channel, version, commit):
    return "beta_" + commit if channel == "beta" else version


def public_key():
    path = ROOT / "resources" / "solar-update.pub"
    if path.is_symlink() or not path.is_file() or not 0 < path.stat().st_size <= 256:
        raise UpdateError("The committed update public key is unavailable.")
    try:
        raw = base64.b64decode(path.read_text(encoding="ascii").strip(), validate=True).decode("ascii")
        lines = raw.splitlines()
        key = lines[1]
        decoded = base64.b64decode(key, validate=True)
        if len(lines) != 2 or not lines[0].startswith("untrusted comment:") or len(decoded) != 42:
            raise ValueError()
    except (ValueError, UnicodeError, IndexError):
        raise UpdateError("The committed update public key is invalid.") from None
    return key


def clean_environment():
    return {key: value for key, value in os.environ.items()
            if key not in {"SOLAR_UPDATE_SIGNING_KEY", "SOLAR_UPDATE_SIGNING_PASSWORD", "GITHUB_TOKEN", "GH_TOKEN",
                           "TAURI_SIGNING_PRIVATE_KEY", "TAURI_SIGNING_PRIVATE_KEY_PATH", "TAURI_SIGNING_PRIVATE_KEY_PASSWORD"}}


def signature_bytes(encoded):
    if not isinstance(encoded, str) or not 0 < len(encoded) <= MAX_SIGNATURE:
        raise UpdateError("Update signature exceeds its size limit.")
    try:
        raw = base64.b64decode(encoded.strip(), validate=True)
        if not raw.startswith(b"untrusted comment:") or len(raw) > MAX_SIGNATURE:
            raise ValueError()
        return raw
    except (ValueError, UnicodeError):
        raise UpdateError("Update signature is malformed.") from None


def verify_file(path, signature):
    """Minisign verifies both the payload signature and its trusted comment."""
    raw = signature_bytes(signature)
    key = public_key()
    with tempfile.TemporaryDirectory(prefix="solar-update-verify-") as temporary:
        signature_path = Path(temporary) / "signature.minisig"
        signature_path.write_bytes(raw)
        try:
            result = subprocess.run(["minisign", "-Vm", str(path), "-x", str(signature_path), "-P", key, "-q"],
                                    stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                                    env=clean_environment(), timeout=60, check=False)
        except (OSError, subprocess.SubprocessError):
            raise UpdateError("Update signature verification failed.") from None
        if result.returncode:
            raise UpdateError("Update signature verification failed.")


def verify_signature(raw, signature):
    with tempfile.TemporaryDirectory(prefix="solar-update-manifest-") as temporary:
        path = Path(temporary) / "manifest.json"
        path.write_bytes(raw)
        verify_file(path, signature)


def sign_file(path, version):
    key = os.environ.get("SOLAR_UPDATE_SIGNING_KEY", "")
    password = os.environ.get("SOLAR_UPDATE_SIGNING_PASSWORD", "")
    if not 0 < len(key) <= 32768 or len(password) > 4096:
        raise UpdateError("The update signing key is unavailable or oversized.")
    env = clean_environment()
    env.update(TAURI_SIGNING_PRIVATE_KEY=key, TAURI_SIGNING_PRIVATE_KEY_PASSWORD=password)
    with tempfile.TemporaryDirectory(prefix="solar-update-sign-") as temporary:
        candidate = Path(temporary) / path.name
        shutil.copyfile(path, candidate, follow_symlinks=False)
        try:
            result = subprocess.run(["node", str(ROOT / "node_modules/@tauri-apps/cli/tauri.js"),
                                     "signer", "sign", "--app-version", version, str(candidate)],
                                    stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                                    env=env, timeout=120, check=False)
        except (OSError, subprocess.SubprocessError):
            raise UpdateError("Update signing failed; key details withheld.") from None
        signed = candidate.with_name(candidate.name + ".sig")
        if result.returncode or not signed.is_file() or signed.stat().st_size > MAX_SIGNATURE:
            raise UpdateError("Update signing failed; key details withheld.")
        signature = signed.read_text(encoding="ascii").strip()
    verify_file(path, signature)
    return signature


def unique_object(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise UpdateError("Update metadata contains duplicate fields.")
        result[key] = value
    return result


def manifest_marker(identity):
    manifest, signature = update_names(identity)
    return f"<!-- solar-update:v1 manifest={manifest} signature={signature} -->"


def validate_manifest(raw, signature, *, channel, version, commit, identity, asset_info):
    if not 0 < len(raw) <= MAX_MANIFEST:
        raise UpdateError("Update metadata exceeds its size limit.")
    # Authenticate the exact bytes before interpreting any fields or URLs.
    verify_signature(raw, signature)
    try:
        value = json.loads(raw, object_pairs_hook=unique_object)
    except (ValueError, UnicodeError):
        raise UpdateError("Update metadata is malformed.") from None
    expected_keys = {"schema", "channel", "version", "source_commit", "artifact_identity", "pub_date", "notes", "platforms"}
    if (not isinstance(value, dict) or set(value) != expected_keys or type(value.get("schema")) is not int or value["schema"] != 1
            or value.get("channel") != channel or (version is not None and value.get("version") != version)
            or not isinstance(value.get("version"), str)
            or not re.fullmatch(r"(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)", value["version"])
            or value.get("source_commit") != commit or value.get("artifact_identity") != identity
            or not isinstance(value.get("notes"), str) or len(value["notes"].encode()) > 128 * 1024
            or not isinstance(value.get("pub_date"), str)):
        raise UpdateError("Signed update metadata differs from its release identity.")
    try:
        date = datetime.fromisoformat(value["pub_date"].replace("Z", "+00:00"))
        if date.tzinfo is None:
            raise ValueError()
    except ValueError:
        raise UpdateError("Signed update publication date is invalid.") from None
    platforms = value["platforms"]
    if not isinstance(platforms, dict) or set(platforms) != set(PLATFORMS):
        raise UpdateError("Signed update platform inventory is invalid.")
    names = payload_names(identity)
    tag = "beta" if channel == "beta" else version
    for platform, index in PLATFORMS.items():
        item = platforms[platform]
        name = names[index]
        info = asset_info[name]
        if (not isinstance(item, dict) or set(item) != {"url", "signature", "size", "sha256"}
                or item.get("url") != f"https://github.com/rkw6086/solar/releases/download/{tag}/{name}"
                or type(item.get("size")) is not int or not 0 < item["size"] <= MAX_ASSET_BYTES
                or item["size"] != info["size"] or item.get("sha256") != info["sha256"]):
            raise UpdateError("Signed update payload differs from the verified release asset.")
        signature_bytes(item.get("signature"))
    return value


def create_update_files(config, files, notes):
    if config.channel not in ("release", "beta") or not re.fullmatch(r"[0-9a-f]{40}", config.commit):
        raise UpdateError("Update signing requires an exact release channel and source commit.")
    identity = identity_for(config.channel, config.version, config.commit)
    names = payload_names(identity)
    manifest_name, signature_name = update_names(identity)
    manifest = config.directory / manifest_name
    existing = None
    if manifest.exists() or manifest.is_symlink():
        if manifest.is_symlink() or not manifest.is_file() or manifest.stat().st_size > MAX_MANIFEST:
            raise UpdateError("Existing updater metadata is not a bounded regular file.")
        try:
            existing = json.loads(manifest.read_bytes(), object_pairs_hook=unique_object)
        except (ValueError, UnicodeError):
            raise UpdateError("Existing updater metadata is malformed.") from None
    platforms = {}
    for platform, index in PLATFORMS.items():
        name = names[index]
        path, digest = files[name]
        try:
            signature = existing["platforms"][platform]["signature"] if existing is not None else sign_file(path, config.version)
        except (KeyError, TypeError):
            raise UpdateError("Existing updater metadata is incomplete.") from None
        if existing is not None:
            verify_file(path, signature)
        platforms[platform] = {
            "url": f"https://github.com/rkw6086/solar/releases/download/{config.tag}/{name}",
            "signature": signature, "size": path.stat().st_size, "sha256": digest,
        }
    document = {"schema": 1, "channel": config.channel, "version": config.version,
                "source_commit": config.commit, "artifact_identity": identity, "pub_date": config.pub_date,
                "notes": notes.strip(), "platforms": platforms}
    raw = (json.dumps(document, sort_keys=True, separators=(",", ":"), ensure_ascii=False) + "\n").encode()
    if len(raw) > MAX_MANIFEST:
        raise UpdateError("Update metadata exceeds its size limit.")
    write_exact(manifest, raw)
    signature_path = config.directory / signature_name
    if signature_path.exists() or signature_path.is_symlink():
        if signature_path.is_symlink() or not signature_path.is_file() or signature_path.stat().st_size > MAX_SIGNATURE:
            raise UpdateError("Existing updater signature is not a bounded regular file.")
        signature = signature_path.read_text(encoding="ascii").strip()
    else:
        signature = sign_file(manifest, config.version)
    validate_manifest(raw, signature, channel=config.channel, version=config.version, commit=config.commit,
                      identity=identity, asset_info={name: {"size": path.stat().st_size, "sha256": digest}
                                                    for name, (path, digest) in files.items()})
    write_exact(config.directory / signature_name, (signature + "\n").encode("ascii"))
    for name in (manifest_name, signature_name):
        path = config.directory / name
        files[name] = (path, hashlib.sha256(path.read_bytes()).hexdigest())
    # Publication adds the signed metadata to the already verified payload set.
    checksum = config.directory / "SHA256SUMS"
    checksum.write_text("".join(f"{digest}  {name}\n" for name, (_path, digest) in sorted(files.items())
                                if name != "SHA256SUMS"), encoding="ascii")
    files["SHA256SUMS"] = (checksum, hashlib.sha256(checksum.read_bytes()).hexdigest())
    return files


def write_exact(path, value):
    if path.exists() or path.is_symlink():
        if path.is_symlink() or not path.is_file() or path.read_bytes() != value:
            raise UpdateError("Existing updater metadata differs from this exact candidate.")
        return
    with path.open("xb") as output:
        output.write(value)
