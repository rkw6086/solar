"""Updater metadata binds the channel, exact source and verified payloads."""
import base64
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import signed_updates as MODULE
from release_packages import payload_names, update_names

REPO = Path(__file__).resolve().parents[2]


def fixture_signature(data):
    return base64.b64encode(b"untrusted comment: fixture\n" + hashlib.sha256(data).hexdigest().encode()).decode()


def fixture_verify(data, signature):
    if signature.strip() != fixture_signature(data):
        raise MODULE.UpdateError("Invalid fixture signature")


class SignedMetadataTests(unittest.TestCase):
    def test_runtime_configuration_uses_the_committed_verification_key(self):
        config = json.loads((REPO / "src-tauri/tauri.conf.json").read_text())
        plugin = config["plugins"]["updater"]
        self.assertEqual(plugin["pubkey"], (REPO / "resources/solar-update.pub").read_text().strip())
        self.assertIs(plugin["requireSignedVersion"], True)
        self.assertEqual(plugin["windows"]["installMode"], "passive")

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.directory = Path(self.temp.name)
        self.config = SimpleNamespace(directory=self.directory, channel="release", version="1.2.3",
                                      tag="1.2.3", commit="a" * 40, pub_date="2026-11-30T00:00:00Z")
        self.files = {}
        for name in payload_names("1.2.3"):
            path = self.directory / name
            path.write_bytes(name.encode())
            self.files[name] = (path, hashlib.sha256(path.read_bytes()).hexdigest())
        for name, implementation in [
            ("sign_file", lambda path, version: fixture_signature(path.read_bytes())),
            ("verify_file", lambda path, signature: fixture_verify(path.read_bytes(), signature)),
            ("verify_signature", fixture_verify),
        ]:
            active = patch.object(MODULE, name, side_effect=implementation)
            active.start()
            self.addCleanup(active.stop)

    def validate(self, raw, signature=None, **changes):
        params = dict(channel="release", version="1.2.3", commit="a" * 40, identity="1.2.3",
                      asset_info={name: {"size": path.stat().st_size, "sha256": digest}
                                  for name, (path, digest) in self.files.items()})
        params.update(changes)
        return MODULE.validate_manifest(raw, signature or fixture_signature(raw), **params)

    def prepared(self):
        MODULE.create_update_files(self.config, self.files, "- Test update.")
        return (self.directory / update_names("1.2.3")[0]).read_bytes()

    def test_signed_payload_and_metadata_inventory_and_retry(self):
        raw = self.prepared()
        value = self.validate(raw)
        self.assertEqual(set(value["platforms"]), set(MODULE.PLATFORMS))
        self.assertEqual(len(self.files), 8)
        before = {path.name: path.read_bytes() for path, _digest in self.files.values()}
        MODULE.create_update_files(self.config, self.files, "- Test update.")
        self.assertEqual(before, {path.name: path.read_bytes() for path, _digest in self.files.values()})
        checksums = (self.directory / "SHA256SUMS").read_text().splitlines()
        self.assertEqual(len(checksums), 7)

    def test_tampered_bytes_are_rejected_before_json_parsing(self):
        raw = self.prepared()
        with self.assertRaisesRegex(MODULE.UpdateError, "signature"):
            self.validate(raw.replace(b"1.2.3", b"9.9.9"), fixture_signature(raw))

    def test_signed_source_channel_version_and_payload_replays_are_rejected(self):
        original = json.loads(self.prepared())
        mutations = [
            ("channel", "beta"), ("version", "1.2.2"), ("source_commit", "b" * 40),
            ("artifact_identity", "beta_" + "a" * 40), ("schema", 2), ("schema", True), ("unexpected", True),
            ("pub_date", "not-a-date"),
        ]
        for field, value in mutations:
            with self.subTest(field=field):
                raw = json.dumps({**original, field: value}).encode()
                with self.assertRaises(MODULE.UpdateError):
                    self.validate(raw)
        for field, value in [("url", "https://example.com/update"), ("sha256", "0" * 64), ("size", 10)]:
            with self.subTest(payload_field=field):
                document = json.loads(json.dumps(original))
                document["platforms"]["darwin-aarch64"][field] = value
                with self.assertRaises(MODULE.UpdateError):
                    self.validate(json.dumps(document).encode())

    def test_duplicate_fields_and_unknown_platforms_are_rejected(self):
        raw = self.prepared()
        duplicate = raw.replace(b'"schema":1', b'"schema":1,"schema":1')
        with self.assertRaisesRegex(MODULE.UpdateError, "duplicate"):
            self.validate(duplicate)
        document = json.loads(raw)
        document["platforms"]["another-platform"] = document["platforms"]["darwin-aarch64"]
        with self.assertRaises(MODULE.UpdateError):
            self.validate(json.dumps(document).encode())

    def test_existing_metadata_cannot_be_rebound_to_new_bytes(self):
        self.prepared()
        path, _digest = self.files[payload_names("1.2.3")[4]]
        path.write_bytes(b"new app archive")
        with self.assertRaises(MODULE.UpdateError):
            MODULE.create_update_files(self.config, self.files, "- Test update.")


@unittest.skipUnless(shutil.which("minisign") and shutil.which("node")
                     and (REPO / "node_modules/@tauri-apps/cli/tauri.js").is_file(),
                     "Tauri CLI and minisign are required for the real crypto fixture")
class RealSignatureTests(unittest.TestCase):
    def test_tauri_signatures_verify_and_bind_the_app_version(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            key = root / "fixture.key"
            signer = REPO / "node_modules/@tauri-apps/cli/tauri.js"
            subprocess.run(["node", str(signer), "signer", "generate", "--ci", "--password", "fixture-only",
                            "--write-keys", str(key)], check=True, capture_output=True, timeout=30)
            (root / "resources").mkdir()
            (root / "resources/solar-update.pub").write_bytes(key.with_suffix(".key.pub").read_bytes())
            (root / "node_modules").symlink_to(REPO / "node_modules", target_is_directory=True)
            payload = root / "payload"
            payload.write_bytes(b"A disposable updater payload.")
            with patch.object(MODULE, "ROOT", root), patch.dict(os.environ, {
                "SOLAR_UPDATE_SIGNING_KEY": key.read_text(), "SOLAR_UPDATE_SIGNING_PASSWORD": "fixture-only",
            }):
                signature = MODULE.sign_file(payload, "1.2.3")
                MODULE.verify_file(payload, signature)
                self.assertIn("1.2.3", base64.b64decode(signature).decode())
                payload.write_bytes(b"A tampered updater payload.")
                with self.assertRaisesRegex(MODULE.UpdateError, "verification"):
                    MODULE.verify_file(payload, signature)
                config = SimpleNamespace(directory=root, channel="beta", version="1.2.3", tag="beta",
                                         commit="b" * 40, pub_date="2026-11-30T00:00:00Z")
                identity = "beta_" + config.commit
                files = {}
                for name in payload_names(identity):
                    path = root / name
                    path.write_bytes(("Fixture " + name).encode())
                    files[name] = (path, hashlib.sha256(path.read_bytes()).hexdigest())
                MODULE.create_update_files(config, files, "- Real cryptographic fixture.")
                manifest_name, signature_name = update_names(identity)
                raw = (root / manifest_name).read_bytes()
                encoded = (root / signature_name).read_text()
                MODULE.validate_manifest(raw, encoded, channel="beta", version="1.2.3", commit=config.commit,
                                         identity=identity, asset_info={name: {"size": path.stat().st_size, "sha256": digest}
                                                                     for name, (path, digest) in files.items()})
                with self.assertRaisesRegex(MODULE.UpdateError, "verification"):
                    MODULE.validate_manifest(raw.replace(b"1.2.3", b"1.2.4"), encoded, channel="beta",
                                             version="1.2.4", commit=config.commit, identity=identity, asset_info={})


if __name__ == "__main__":
    unittest.main()
