#!/usr/bin/env python3
"""Publish verified GitHub downloads, retaining one stable release and one beta.

Publication uses authenticated draft discovery, verified asset downloads,
and lease-protected rolling tag operations.
"""
from __future__ import annotations

import hashlib
import hmac
import json
import os
from pathlib import Path
import re
import secrets
import tempfile
import subprocess
import sys
import time
from contextlib import contextmanager
from dataclasses import dataclass, field, replace
from datetime import datetime
import urllib.error
import urllib.parse
import urllib.request

from release_packages import (PackageError, android_name, mobile_names, package_names, payload_names,
                              update_names, parse_checksums, regular_file)
from signed_updates import (MAX_MANIFEST, MAX_SIGNATURE, UPDATE_MARKER, UpdateError,
                            create_update_files, manifest_marker, validate_manifest)

VERSION = re.compile(r"(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\Z")
MAX_ASSET_BYTES = 512 * 1024 * 1024
COMMIT = re.compile(r"(?:[0-9a-f]{40}|[0-9a-f]{64})\Z")
STAGE = re.compile(r"beta-stage-([0-9a-f]{40}|[0-9a-f]{64})-[0-9a-f]{16}\Z")
ANDROID_TAG = re.compile(r"android-(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\Z")
ROOT = Path(__file__).resolve().parents[2]
PACKAGE_MARKER = "<!-- solar-packages:v1 platforms=macos,windows,linux -->"
MOBILE_MARKER = "<!-- solar-mobile:v1 platforms=android,ios-simulator -->"
ANDROID_MARKER = "<!-- solar-mobile:v1 platforms=android -->"
BRIDGE_MARKER = "<!-- solar-android-bridge:v1 -->"
BETA_NAME = "Solar Beta"


class PublishError(Exception):
    pass


class AssetMismatch(PublishError):
    pass


class MissingResource(PublishError):
    pass


class StaleBeta(PublishError):
    """A newer main commit supersedes work that has not entered cutover."""


@dataclass(frozen=True)
class Config:
    version: str
    tag: str
    directory: Path
    server: str
    repository: str
    commit: str
    token: str = field(repr=False)
    notes: str | None = None
    channel: str = "release"
    previous_beta: str | None = None
    previous_beta_release_id: int | None = None
    pub_date: str = "1970-01-01T00:00:00Z"

    @classmethod
    def from_env(cls, env):
        version = env.get("SOLAR_RELEASE_VERSION", "")
        channel = env.get("SOLAR_BUILD_CHANNEL", "")
        commit = env.get("SOLAR_RELEASE_SHA", "")
        if channel not in ("release", "beta") or not VERSION.fullmatch(version) or not COMMIT.fullmatch(commit) or set(commit) == {"0"}:
            raise PublishError("Publication requires a validated stable or beta source.")
        if (env.get("GITHUB_SERVER_URL") != "https://github.com"
                or env.get("GITHUB_REPOSITORY") != "rkw6086/solar"
                or env.get("GITHUB_API_URL", "https://api.github.com") != "https://api.github.com"):
            raise PublishError("Publication is restricted to Solar on GitHub.")
        event, ref = env.get("GITHUB_EVENT_NAME"), env.get("GITHUB_REF")
        if channel == "release" and (event != "push" or ref != "refs/tags/" + version):
            raise PublishError("Stable publication requires its pushed version tag.")
        if channel == "beta" and (event not in ("push", "workflow_dispatch") or ref != "refs/heads/main"):
            raise PublishError("Beta publication requires a pushed or manual main run.")
        if channel == "beta" and event == "push":
            try:
                event_path = Path(env.get("GITHUB_EVENT_PATH", ""))
                if not event_path.is_file() or event_path.stat().st_size > 32 * 1024 * 1024:
                    raise ValueError()
                payload = json.loads(event_path.read_text(encoding="utf-8"))
                if (not isinstance(payload, dict) or payload.get("deleted") is not False
                        or payload.get("ref") != "refs/heads/main" or payload.get("after") != commit
                        or env.get("GITHUB_SHA") != commit):
                    raise ValueError()
            except (OSError, ValueError, UnicodeError):
                raise PublishError("Beta push must be a validated, non-deleted main update.") from None
        if channel == "beta" and env.get("SOLAR_BETA_ID") != commit:
            raise PublishError("Beta identity does not match its validated source.")
        token = env.get("GITHUB_TOKEN", "")
        if not token or any(character.isspace() for character in token):
            raise PublishError("GITHUB_TOKEN is missing or malformed.")
        directory = Path(env.get("SOLAR_RELEASE_DIR", ""))
        if not directory.is_absolute() or not directory.is_dir() or directory.is_symlink():
            raise PublishError("SOLAR_RELEASE_DIR must be an absolute regular artifact directory.")
        notes = None
        if env.get("SOLAR_RELEASE_NOTES_FILE"):
            path = Path(env["SOLAR_RELEASE_NOTES_FILE"])
            if path.is_symlink() or not path.is_file() or not 0 < path.stat().st_size <= 128 * 1024:
                raise PublishError("Release notes must be a bounded regular file.")
            notes = path.read_text(encoding="utf-8")
        previous = env.get("SOLAR_PREVIOUS_BETA_SHA") or None
        previous_id = env.get("SOLAR_PREVIOUS_BETA_RELEASE_ID") or None
        if previous and not COMMIT.fullmatch(previous):
            raise PublishError("Previous beta identity must be an exact commit.")
        if bool(previous) != bool(previous_id) or (previous_id and not re.fullmatch(r"[1-9][0-9]{0,18}", previous_id)):
            raise PublishError("Previous beta needs its exact source and release identity.")
        pub_date = env.get("SOLAR_PUBLICATION_DATE", "")
        try:
            if datetime.fromisoformat(pub_date.replace("Z", "+00:00")).tzinfo is None:
                raise ValueError()
        except ValueError:
            raise PublishError("Publication requires the validated source timestamp.") from None
        return cls(version, "beta" if channel == "beta" else version, directory,
                   "https://github.com", "rkw6086/solar", commit, token, notes, channel,
                   previous, int(previous_id) if previous_id else None,
                   pub_date)


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


class GitHub:
    def __init__(self, config, opener=None):
        self.config = config
        self.opener = opener or urllib.request.build_opener(NoRedirect())
        self.api = "https://api.github.com/repos/" + config.repository
        self.verified_asset_digests = {}
        self.asset_ids = {}

    def api_request(self, method, path, body=None, upload=None, missing_ok=False):
        headers = {"Authorization": "Bearer " + self.config.token,
                   "Accept": "application/vnd.github+json", "X-GitHub-Api-Version": "2026-03-10"}
        if method == "GET":
            # Release/retention decisions must not reuse an intermediary's
            # cached response after a successful mutation.
            headers.update({"Cache-Control": "no-cache", "Pragma": "no-cache"})
        url, data, stream = self.api + path, None, None
        if upload is not None:
            if method != "POST" or not re.fullmatch(r"/releases/[1-9][0-9]*/assets\?name=[A-Za-z0-9_.%-]+", path):
                raise PublishError("Invalid release asset upload identity.")
            url = "https://uploads.github.com/repos/" + self.config.repository + path
            stream = upload.open("rb")
            data = stream
            headers.update({"Content-Type": "application/octet-stream", "Content-Length": str(upload.stat().st_size)})
        elif body is not None:
            data = json.dumps(body).encode()
            headers["Content-Type"] = "application/json"
        try:
            with self.opener.open(urllib.request.Request(url, data=data, headers=headers, method=method),
                                  timeout=300 if stream else 60) as response:
                data = response.read(8 * 1024 * 1024 + 1)
                if len(data) > 8 * 1024 * 1024:
                    raise PublishError("Release API returned an oversized response.")
                return json.loads(data) if data else None
        except urllib.error.HTTPError as error:
            status = error.code
            error.close()
            if status == 404 and missing_ok:
                return None
            if status == 404:
                raise MissingResource("GitHub release API resource was not found.") from None
            raise PublishError(f"GitHub release API returned HTTP {status}; reconcile state before retrying a write.") from None
        except (urllib.error.URLError, TimeoutError, json.JSONDecodeError):
            raise PublishError("GitHub API operation failed; a write may have completed. Reconcile retained state before retrying.") from None
        finally:
            if stream is not None:
                stream.close()

    def tag(self, name, missing_ok=False):
        path = "/git/ref/tags/" + urllib.parse.quote(name, safe="")
        if name == "beta" or STAGE.fullmatch(name):
            path += "?solar_ref_check=" + secrets.token_hex(8)
        value = self.api_request("GET", path, missing_ok=missing_ok)
        if value is None:
            return None
        if value.get("ref") != "refs/tags/" + name:
            raise PublishError("Unexpected GitHub tag identity.")
        obj = value.get("object", {})
        for _ in range(8):
            if obj.get("type") == "commit" and COMMIT.fullmatch(obj.get("sha", "")):
                return {"name": name, "commit": {"sha": obj["sha"]}, "object": value["object"]}
            if obj.get("type") != "tag" or not COMMIT.fullmatch(obj.get("sha", "")):
                break
            obj = self.api_request("GET", "/git/tags/" + obj["sha"]).get("object", {})
        raise PublishError("GitHub tag does not identify a bounded commit object.")

    def lease_tag(self, name, expected, target):
        if name != "beta" and not STAGE.fullmatch(name) and not ANDROID_TAG.fullmatch(name):
            raise PublishError("Only beta, its staging aliases, and Android sidecar tags can be changed.")
        if ANDROID_TAG.fullmatch(name) and expected:
            raise PublishError("Android sidecar tags are immutable.")
        if expected and not COMMIT.fullmatch(expected):
            raise PublishError("Invalid rolling tag lease.")
        if target and target != self.config.commit:
            raise PublishError("Rolling aliases can only point to this verified source.")
        with tempfile.TemporaryDirectory(prefix="solar-beta-auth-") as directory:
            askpass = Path(directory) / "askpass.py"
            askpass.write_text("#!/usr/bin/env python3\nimport os,sys\np=sys.argv[1].lower() if len(sys.argv)>1 else ''\n"
                "if 'github.com' not in p: sys.exit(1)\n"
                "if 'username' in p: print('x-access-token')\n"
                "elif 'password' in p: print(os.environ['SOLAR_PUBLISH_TOKEN'])\n"
                "else: sys.exit(1)\n")
            askpass.chmod(0o700)
            env = {key: value for key, value in os.environ.items()
                   if not key.startswith("GIT_") and key not in ("GH_TOKEN", "GITHUB_TOKEN", "SSH_ASKPASS", "SSH_ASKPASS_REQUIRE")}
            env.update(GIT_ASKPASS=str(askpass), GIT_TERMINAL_PROMPT="0", GIT_CONFIG_GLOBAL=os.devnull,
                       GIT_CONFIG_NOSYSTEM="1", SOLAR_PUBLISH_TOKEN=self.config.token)
            try:
                result = subprocess.run(["git", "-c", "credential.helper=", "-c", "core.hooksPath=" + os.devnull,
                    "-c", "http.followRedirects=false", "push", "--no-follow-tags",
                    "--force-with-lease=refs/tags/" + name + ":" + (expected or ""),
                    "https://github.com/" + self.config.repository + ".git", (target or "") + ":refs/tags/" + name],
                    cwd=ROOT, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                    timeout=120, check=False)
            except (OSError, subprocess.SubprocessError):
                raise PublishError("Rolling tag update outcome is unknown; reconcile state before retrying.") from None
            if result.returncode:
                raise PublishError("Rolling tag lease was rejected or transport failed; no other refs were changed.")
        # Git's push can succeed before the REST ref lookup reflects the write.
        # Confirm by reading again without repeating the lease-protected push.
        for delay in (0, 0.5, 1, 2, 4, 8):
            if delay:
                time.sleep(delay)
            current = (self.tag(name, missing_ok=True) or {}).get("commit", {}).get("sha")
            if current == target:
                return
            if current is not None and current != expected:
                raise PublishError("Rolling alias changed after the update; left unchanged.")
        raise PublishError("Rolling tag update was not confirmed after waiting for GitHub.")

    def release_for_tag(self, name, missing_ok=False):
        # GitHub's by-tag endpoint omits drafts. List using the privileged
        # publication token, then re-read the exact record before acting on it.
        matches = [value for value in list_all(self, "/releases") if value.get("tag_name") == name]
        if len(matches) > 1:
            raise PublishError("Multiple releases claim the same tag; inspect them before continuing.")
        if not matches:
            if missing_ok:
                return None
            raise MissingResource("GitHub release was not found.")
        result = self.api_request("GET", f"/releases/{matches[0]['id']}")
        if result.get("tag_name") != name or result.get("id") != matches[0]["id"]:
            raise PublishError("Release changed during authenticated lookup.")
        return result

    def request(self, method, path, body=None, upload=None, missing_ok=False):
        route = urllib.parse.urlsplit(path)
        if route.path.startswith("/tags/"):
            name = urllib.parse.unquote(route.path[len("/tags/"):])
            if method == "GET":
                return self.tag(name, missing_ok)
            if method == "DELETE":
                if name != "beta" and not STAGE.fullmatch(name):
                    raise PublishError("Only beta and its owned staging aliases may be removed.")
                current = self.tag(name, missing_ok=True)
                if current is not None:
                    obj = current.get("object", {})
                    if obj.get("type") != "commit":
                        raise PublishError("Rolling aliases must use lightweight source tags.")
                    expected = (self.config.previous_beta, self.config.commit) if name == "beta" else (STAGE.fullmatch(name)[1],)
                    if obj["sha"] not in expected:
                        raise PublishError("Rolling alias changed before deletion; left unchanged.")
                    self.lease_tag(name, obj["sha"], None)
                return None
            raise PublishError("Unsupported tag operation.")
        if route.path.startswith("/releases/tags/") and method == "GET":
            return self.release_for_tag(urllib.parse.unquote(route.path[len("/releases/tags/"):]), missing_ok)
        # Materialize each staging ref before making or updating a draft so
        # GitHub never changes it into an internal untagged-* placeholder.
        if (method == "POST" and route.path == "/releases") or (method == "PATCH" and body and "tag_name" in body):
            name = body["tag_name"]
            current = self.tag(name, missing_ok=True)
            if current is None:
                self.lease_tag(name, None, body["target_commitish"])
            elif current["commit"]["sha"] != body["target_commitish"]:
                raise PublishError("Release tag differs from the staged source.")
        params = urllib.parse.parse_qsl(route.query)
        params = [("per_page" if key == "limit" else key, value) for key, value in params]
        path = route.path + ("?" + urllib.parse.urlencode(params) if params else "")
        result = self.api_request(method, path, body, upload, missing_ok)
        if method == "GET" and route.path == "/branches/main" and result:
            result["commit"]["id"] = result["commit"]["sha"]
        if method == "GET" and re.fullmatch(r"/releases/[1-9][0-9]*/assets", route.path) and isinstance(result, list):
            for asset in result:
                self.asset_ids[asset["browser_download_url"]] = asset["id"]
        return result

    def download(self, url, limit, expected_size=None, digest=False):
        asset_id = self.asset_ids.get(url)
        if not isinstance(asset_id, int) or asset_id <= 0:
            raise PublishError("Download must match freshly read GitHub asset metadata.")
        url = self.api + f"/releases/assets/{asset_id}"
        for _ in range(6):
            parsed = urllib.parse.urlsplit(url)
            if parsed.scheme != "https" or not parsed.hostname or parsed.username or parsed.password:
                raise PublishError("Release download is not a safe HTTPS URL.")
            headers = {"Accept": "application/octet-stream"}
            if parsed.netloc == "api.github.com":
                headers.update(Authorization="Bearer " + self.config.token)
                headers["X-GitHub-Api-Version"] = "2026-03-10"
            try:
                with self.opener.open(urllib.request.Request(url, headers=headers), timeout=180) as response:
                    value = hashlib.sha256() if digest else bytearray()
                    size = 0
                    while chunk := response.read(1024 * 1024):
                        size += len(chunk)
                        if size > limit or (expected_size is not None and size > expected_size):
                            raise PublishError("Release download exceeded its declared bounds.")
                        value.update(chunk) if digest else value.extend(chunk)
                    if expected_size is not None and size != expected_size:
                        raise PublishError("Release asset download size did not match metadata.")
                    return value.hexdigest() if digest else bytes(value)
            except urllib.error.HTTPError as error:
                status, location = error.code, error.headers.get("Location")
                error.close()
                if status in (301, 302, 303, 307, 308) and location:
                    url = urllib.parse.urljoin(url, location)
                    continue
                raise PublishError(f"Release asset download returned HTTP {status}; URLs and credentials withheld.") from None
            except (urllib.error.URLError, TimeoutError):
                raise PublishError("Release download failed; URLs and credentials withheld.") from None
        raise PublishError("Release download exceeded its redirect limit.")

    def download_bytes(self, url, limit):
        return self.download(url, limit)

    def download_digest(self, url, expected_size):
        return self.download(url, MAX_ASSET_BYTES, expected_size, digest=True)


class FreshBetaClient:
    """The caller holds the shared publication lock, never the whole build.

    Main may advance while packages build or upload. Before cutover, every
    remote write checks it again. Once removal starts, finish the coherent
    beta alias/release handover even if main advances; never strand downloads.
    """

    def __init__(self, config, client):
        self.config = config
        self.client = client
        self.in_cutover = False

    def __getattr__(self, name):
        return getattr(self.client, name)

    def require_fresh(self):
        branch = self.client.request("GET", "/branches/main")
        commit = branch.get("commit", {}) if isinstance(branch, dict) else {}
        sha = commit.get("id", commit.get("sha")) if isinstance(commit, dict) else None
        if not isinstance(sha, str) or not COMMIT.fullmatch(sha):
            raise PublishError("Main did not return a valid source identity.")
        if sha != self.config.commit:
            raise StaleBeta("Main advanced during this beta build; newer source takes precedence.")

    def request(self, method, *args, **kwargs):
        if method != "GET" and not self.in_cutover:
            self.require_fresh()
        return self.client.request(method, *args, **kwargs)

    def adopt(self, config):
        self.config = config
        self.client.config = config

    @contextmanager
    def cutover(self):
        self.require_fresh()
        self.in_cutover = True
        try:
            yield
        finally:
            self.in_cutover = False


def file_digest(path):
    digest = hashlib.sha256()
    with path.open("rb") as source:
        while chunk := source.read(1024 * 1024):
            digest.update(chunk)
    return digest.hexdigest()


def release_files(config):
    identity = "beta_" + config.commit if config.channel == "beta" else config.version
    names = payload_names(identity)
    if config.channel == "beta":
        names = (*names, *mobile_names(identity))
    elif config.channel == "release":
        names = (*names, android_name(identity))
    paths = [config.directory / name for name in (*names, "SHA256SUMS")]
    try:
        for path in paths:
            regular_file(path, 4096 if path.name == "SHA256SUMS" else MAX_ASSET_BYTES)
        # A same-workspace retry can retain the signed metadata generated on
        # its first attempt. Revalidate the payload subset before reusing it.
        checksum_names = names
        if all((config.directory / name).is_file() for name in update_names(identity)):
            checksum_names = (*names, *update_names(identity))
        hashes = parse_checksums(paths[-1].read_bytes(), checksum_names)
    except PackageError as error:
        raise PublishError(str(error)) from None
    files = {path.name: (path, file_digest(path)) for path in paths}
    if any(not hmac.compare_digest(files[name][1], hashes[name]) for name in names):
        raise PublishError("A release package does not match SHA256SUMS.")
    return files


def stage_fingerprint(files):
    # Include every package, so a rebuilt installer cannot collide with a prior
    # candidate merely because the signed macOS DMG happened to be unchanged.
    manifest = "".join(f"{name} {files[name][1]}\n" for name in sorted(files))
    return hashlib.sha256(manifest.encode("ascii")).hexdigest()[:16]


def notes_from_changelog(version, path):
    try:
        content = path.read_text(encoding="utf-8")
    except (OSError, UnicodeError):
        raise PublishError("CHANGELOG.md is missing or unreadable.") from None
    headings = list(re.finditer(r"(?m)^##[ \t]+\[" + re.escape(version) + r"\](?:[ \t]+[^\r\n]*)?[ \t]*$", content))
    if len(headings) != 1:
        raise PublishError("CHANGELOG.md must contain exactly one section for the release version.")
    remainder = content[headings[0].end():]
    end = re.search(r"(?m)^##[ \t]+", remainder)
    notes = remainder[:end.start() if end else len(remainder)].strip()
    if not notes:
        raise PublishError("The release's CHANGELOG.md section is empty.")
    return notes


def tag_path(tag):
    return "/tags/" + urllib.parse.quote(tag, safe="")


def release_path(tag):
    return "/releases/tags/" + urllib.parse.quote(tag, safe="")


def version_key(version):
    return tuple(int(part) for part in version.split("."))


def list_all(client, path, key=None):
    result = []
    for page in range(1, 201):
        value = client.request("GET", path + ("&" if "?" in path else "?") + f"limit=50&page={page}")
        values = value.get(key) if key and isinstance(value, dict) else value
        if not isinstance(values, list):
            raise PublishError("Unexpected paginated release API response.")
        result.extend(values)
        if len(values) < 50:
            return result
    raise PublishError("Release API listing exceeded its safe bound.")


def owned_identity(release):
    tag, body = release.get("tag_name", ""), release.get("body", "")
    if VERSION.fullmatch(tag) and not release.get("prerelease"):
        pattern = r"<!-- solar-release:v1 tag=" + re.escape(tag) + r" commit=([0-9a-f]{40}|[0-9a-f]{64}) -->"
        matches = re.findall(pattern, body)
        channel = "release"
    elif (tag == "beta" or STAGE.fullmatch(tag)) and release.get("prerelease"):
        matches = re.findall(r"<!-- solar-beta:v1 commit=([0-9a-f]{40}|[0-9a-f]{64}) -->", body)
        channel = "beta"
    else:
        return None
    if len(matches) != 1 or release.get("target_commitish") != matches[0]:
        return None
    if STAGE.fullmatch(tag) and STAGE.fullmatch(tag)[1] != matches[0]:
        return None
    return channel, matches[0]


def require_owned(release, channel, commit, tag):
    if release.get("tag_name") != tag or owned_identity(release) != (channel, commit):
        raise PublishError("Existing release does not match this generated channel and source; left unchanged.")


def check_tag(client, tag, commit):
    value = client.request("GET", tag_path(tag))
    if value.get("name") != tag or value.get("commit", {}).get("sha") != commit:
        raise PublishError("Release tag no longer points to the expected commit.")


def release_assets(client, release):
    values = list_all(client, f"/releases/{release['id']}/assets")
    names = [asset.get("name") for asset in values]
    if len(set(names)) != len(names):
        raise PublishError("Release contains duplicate asset names; left unchanged.")
    return {asset["name"]: asset for asset in values}


def asset_digest(client, asset):
    # GitHub attachment IDs identify immutable file content. Renaming/promoting
    # a release changes its download URL but does not require another 250+ MiB
    # download of the same attachment. Re-read asset metadata at each boundary;
    # a replacement upload has a new ID and must be verified independently.
    cache = getattr(client, "verified_asset_digests", None)
    key = (asset.get("id"), asset.get("size"))
    cacheable = isinstance(key[0], int) and key[0] > 0 and isinstance(cache, dict)
    if cacheable and key in cache:
        return cache[key]
    value = client.download_digest(asset.get("browser_download_url", ""), asset["size"])
    if cacheable:
        cache[key] = value
    return value


def local_assets(client, release, files, complete=False):
    found = release_assets(client, release)
    if not set(found) <= set(files) or (complete and set(found) != set(files)):
        raise AssetMismatch("Release contains unexpected or missing assets; left unchanged.")
    for name, asset in found.items():
        path, digest = files[name]
        if asset.get("size") != path.stat().st_size:
            raise AssetMismatch("Existing release asset has different content; left unchanged.")
        remote = asset_digest(client, asset)
        if not hmac.compare_digest(remote, digest):
            raise AssetMismatch("Existing release asset checksum differs; left unchanged.")
    return found


def mobile_inventory(release, channel):
    body = release.get("body", "")
    lines = body.splitlines()
    count = body.count("<!-- solar-mobile:")
    has_beta_mobile = MOBILE_MARKER in lines
    has_android = ANDROID_MARKER in lines
    if count and (count != 1 or has_beta_mobile == has_android
                  or (has_beta_mobile and channel != "beta")
                  or (has_android and channel != "release")
                  or not (has_beta_mobile or has_android)):
        raise PublishError("Published mobile package inventory marker is invalid.")
    return has_beta_mobile or has_android


def remote_healthy(client, release, allow_legacy=True, require_mobile=False, require_android=False,
                  require_bridge=False):
    identity = owned_identity(release)
    if identity is None or release.get("draft"):
        raise PublishError("Retention requires a published Solar-owned replacement.")
    channel, commit = identity
    tag = release["tag_name"]
    check_tag(client, tag, commit)
    artifact_identity = "beta_" + commit if channel == "beta" else tag
    names = package_names(artifact_identity)
    assets = release_assets(client, release)
    has_mobile = mobile_inventory(release, channel)
    if require_mobile and (channel != "beta" or not has_mobile):
        raise PublishError("Published beta is missing its mobile package inventory marker.")
    if require_android and (channel != "release" or not has_mobile):
        raise PublishError("Published stable release is missing its Android package inventory marker.")
    if require_bridge and (channel != "release" or BRIDGE_MARKER not in (release.get("body") or "").splitlines()
                           or has_mobile or android_name(tag) in assets):
        raise PublishError("Published bridge release is missing its 2.0.0-compatible desktop inventory.")
    # Historical macOS-only releases remain valid retention targets. New
    # publication must always prove the complete four-platform-package set.
    markers = release.get("body", "").count(PACKAGE_MARKER)
    if markers > 1:
        raise PublishError("Published package inventory marker is ambiguous.")
    if has_mobile and markers != 1:
        raise PublishError("Published mobile packages require the desktop package inventory marker.")
    update_markers = UPDATE_MARKER.findall(release.get("body", ""))
    if len(update_markers) > 1 or release.get("body", "").count("<!-- solar-update:") != len(update_markers):
        raise PublishError("Published update inventory marker is ambiguous.")
    expected = {*payload_names(artifact_identity), *update_names(artifact_identity)}
    legacy = allow_legacy and not update_markers
    if legacy:
        if has_mobile:
            raise PublishError("Published mobile packages require the signed update inventory.")
        expected = set(names)
        if markers == 0 and set(assets) == {names[0], "SHA256SUMS"}:
            expected = {names[0]}
    elif update_markers != [update_names(artifact_identity)]:
        raise PublishError("Published update inventory marker differs from its release.")
    if has_mobile:
        expected.update(mobile_names(artifact_identity) if channel == "beta" else (android_name(artifact_identity),))
    if set(assets) != expected | {"SHA256SUMS"}:
        raise PublishError("Published replacement does not have its exact package inventory.")
    checksum = assets["SHA256SUMS"]
    if not isinstance(checksum.get("size"), int) or not 0 < checksum["size"] <= 4096:
        raise PublishError("Replacement checksum size is invalid.")
    data = client.download_bytes(checksum.get("browser_download_url", ""), 4096)
    try:
        hashes = parse_checksums(data, expected)
    except PackageError as error:
        raise PublishError("Replacement " + str(error)) from None
    if len(data) != checksum["size"]:
        raise PublishError("Replacement checksum size changed.")
    for name in expected:
        asset = assets[name]
        if not isinstance(asset.get("size"), int) or not 0 < asset["size"] <= MAX_ASSET_BYTES:
            raise PublishError("Replacement package size is invalid.")
        if not hmac.compare_digest(asset_digest(client, asset), hashes[name]):
            raise PublishError("Replacement remote package failed checksum verification.")
    if not legacy:
        manifest_name, signature_name = update_names(artifact_identity)
        if assets[manifest_name]["size"] > MAX_MANIFEST or assets[signature_name]["size"] > MAX_SIGNATURE:
            raise PublishError("Published update metadata exceeds its size limit.")
        raw = client.download_bytes(assets[manifest_name]["browser_download_url"], MAX_MANIFEST)
        try:
            signature = client.download_bytes(assets[signature_name]["browser_download_url"], MAX_SIGNATURE).decode("ascii")
        except UnicodeError:
            raise PublishError("Published update signature is malformed.") from None
        if (not hmac.compare_digest(hashlib.sha256(raw).hexdigest(), hashes[manifest_name])
                or not hmac.compare_digest(hashlib.sha256(signature.encode("ascii")).hexdigest(), hashes[signature_name])):
            raise PublishError("Published update metadata changed during verification.")
        try:
            validate_manifest(raw, signature, channel=channel,
                              version=tag if channel == "release" else None,
                              commit=commit, identity=artifact_identity,
                              asset_info={name: {"size": assets[name]["size"], "sha256": hashes[name]}
                                          for name in payload_names(artifact_identity)})
        except (UpdateError, ValueError, KeyError) as error:
            raise PublishError("Published update metadata is invalid: " + str(error)) from None
    return assets


def android_sidecar_tag(version):
    return "android-" + version


def latest_owned_stable(client):
    stable = [release for release in list_all(client, "/releases")
              if owned_identity(release) and owned_identity(release)[0] == "release" and not release.get("draft")]
    return max(stable, key=lambda release: version_key(release["tag_name"])) if stable else None


def pre_android_stable(release):
    if owned_identity(release) is None or owned_identity(release)[0] != "release" or release.get("draft"):
        return False
    body = release.get("body") or ""
    assets = {asset.get("name") for asset in release.get("assets") or []}
    identity = release["tag_name"]
    expected = {*payload_names(identity), *update_names(identity), "SHA256SUMS"}
    return (assets == expected and PACKAGE_MARKER in body.splitlines()
            and UPDATE_MARKER.search(body) and BRIDGE_MARKER not in body.splitlines()
            and ANDROID_MARKER not in body.splitlines()
            and android_name(identity) not in assets)


def needs_android_bridge(client):
    latest = latest_owned_stable(client)
    if latest is None:
        return False
    assets = release_assets(client, latest)
    latest = {**latest, "assets": list(assets.values())}
    return pre_android_stable(latest)


def release_body(config, notes, *, bridge=False):
    marker = (f"<!-- solar-beta:v1 commit={config.commit} -->" if config.channel == "beta"
              else f"<!-- solar-release:v1 tag={config.tag} commit={config.commit} -->")
    android_note = ("\n\n**Android ARM64** — Install the APK from Assets. Future APKs from this channel update in place. "
                    "Older debug builds require a one-time reinstall and re-pairing. "
                    "[Check Relay access before uninstalling]"
                    f"(https://github.com/rkw6086/solar/blob/{config.commit}/docs/mobile.md#switching-from-an-android-debug-build). "
                    "If Solar shows **Owner connected**, keep the app installed.")
    if config.channel == "beta":
        mobile = (android_note + "\n\n"
                  "The iOS ZIP runs in the iOS Simulator on an Apple Silicon Mac. "
                  "If you run an older desktop beta, install the desktop package from Assets once to resume automatic updates.")
        inventory = PACKAGE_MARKER + "\n" + MOBILE_MARKER
    elif bridge:
        sidecar = android_sidecar_tag(config.version)
        apk = android_name(config.version)
        mobile = ("\n\n**Android ARM64** — This release keeps the previous desktop download layout so installed "
                  "Solar 2.0.0 can update in place. The signed APK is published separately at "
                  f"[Solar {config.version} Android](https://github.com/rkw6086/solar/releases/tag/{sidecar}) "
                  f"as [`{apk}`](https://github.com/rkw6086/solar/releases/download/{sidecar}/{apk}). "
                  "Verify it with that release's `SHA256SUMS`. Future stable APKs update in place. "
                  "Older debug builds require a one-time reinstall and re-pairing. "
                  "[Check Relay access before uninstalling]"
                  f"(https://github.com/rkw6086/solar/blob/{config.commit}/docs/mobile.md#switching-from-an-android-debug-build). "
                  "If Solar shows **Owner connected**, keep the app installed.")
        inventory = PACKAGE_MARKER + "\n" + BRIDGE_MARKER
    else:
        mobile = (android_note + "\n\n"
                  "If you run an older desktop release, install the desktop package from Assets once to resume automatic updates.")
        inventory = PACKAGE_MARKER + "\n" + ANDROID_MARKER
    return (notes.strip() + "\n\nDownload the installer for your platform below. The macOS DMG is signed and notarized. "
            "Windows and Linux are previews with [platform limitations](https://github.com/rkw6086/solar/blob/main/docs/desktop-builds.md). "
            "The Windows installer is unsigned. Verify your download with SHA256SUMS." + mobile + "\n\n"
            + f"Source commit: `{config.commit}`\n\n{marker}\n{inventory}\n"
            + manifest_marker("beta_" + config.commit if config.channel == "beta" else config.version))


def draft_with_files(config, client, tag, body, files):
    release = client.request("GET", release_path(tag), missing_ok=True)
    if release is None:
        release = client.request("POST", "/releases", body={
            "tag_name": tag, "target_commitish": config.commit, "draft": True,
            "prerelease": config.channel == "beta",
            "name": BETA_NAME if config.channel == "beta" else "Solar " + config.version,
            "body": body,
        })
    require_owned(release, config.channel, config.commit, tag)
    found = local_assets(client, release, files)
    if not release.get("draft") and set(found) != set(files):
        raise PublishError("Published release is incomplete; it will not be overwritten.")
    for name, (path, _) in files.items():
        if name not in found:
            client.request("POST", f"/releases/{release['id']}/assets?name=" + urllib.parse.quote(name, safe=""), upload=path)
            found = local_assets(client, release, files)
    local_assets(client, release, files, complete=True)
    return client.request("GET", f"/releases/{release['id']}")


def delete_owned_release(client, release, before_delete=None):
    identity = owned_identity(release)
    if identity is None:
        raise PublishError("Unrecognized release cannot be removed by retention.")
    current = client.request("GET", f"/releases/{release['id']}", missing_ok=True)
    if current is None:
        return
    if (owned_identity(current) != identity or current.get("tag_name") != release["tag_name"]
            or current.get("draft") != release.get("draft")):
        raise PublishError("Release changed before retention; left unchanged.")
    channel, commit = identity
    artifact_identity = "beta_" + commit if channel == "beta" else release["tag_name"]
    allowed = {"SHA256SUMS", *payload_names(artifact_identity), *update_names(artifact_identity)}
    if mobile_inventory(current, channel):
        allowed.update(mobile_names(artifact_identity) if channel == "beta" else (android_name(artifact_identity),))
    if not set(release_assets(client, current)) <= allowed:
        raise PublishError("Release has unrecognized attachments; retention stopped.")
    before_tag = client.request("GET", tag_path(release["tag_name"]), missing_ok=True)
    if before_tag and before_tag.get("commit", {}).get("sha") != commit:
        raise PublishError("Old release tag changed before retention; left unchanged.")
    # Revalidate retained downloads after inspecting the exact deletion target.
    if before_delete is not None:
        before_delete()
    # GitHub's release endpoint removes attachments, but retains the Git tag.
    client.request("DELETE", f"/releases/{release['id']}")
    if client.request("GET", f"/releases/{release['id']}", missing_ok=True) is not None:
        raise PublishError("Release deletion was not confirmed.")
    if before_tag:
        check_tag(client, release["tag_name"], commit)


def delete_beta_tag(client, tag, commit):
    if tag != "beta" and not STAGE.fullmatch(tag):
        raise PublishError("Only beta and its staging aliases may be removed.")
    value = client.request("GET", tag_path(tag), missing_ok=True)
    if value is None:
        return
    check_tag(client, tag, commit)
    if client.request("GET", release_path(tag), missing_ok=True) is not None:
        raise PublishError("Cannot remove a tag still attached to a release.")
    client.request("DELETE", tag_path(tag))
    if client.request("GET", tag_path(tag), missing_ok=True) is not None:
        raise PublishError("Beta tag deletion was not confirmed.")


def cleanup_stage_tag(client, tag, commit):
    try:
        delete_beta_tag(client, tag, commit)
    except PublishError:
        print("Internal beta staging ref cleanup deferred; verified public downloads remain available.")


def confirm_artifact_deleted(client, artifact):
    # GitHub's artifact metadata can briefly lag a successful DELETE. Poll
    # only fresh GETs, never repeat the mutation or silently accept a failure.
    for delay in (0, 0.5, 1, 2, 4, 8):
        if delay:
            time.sleep(delay)
        path = f"/actions/artifacts/{artifact['id']}?solar_delete_check={secrets.token_hex(8)}"
        remaining = client.request("GET", path, missing_ok=True)
        if remaining is None:
            return
        if (remaining.get("id") != artifact["id"]
                or remaining.get("name") != artifact["name"]
                or remaining.get("workflow_run", {}).get("id") != artifact.get("workflow_run", {}).get("id")):
            raise PublishError("Actions artifact identity changed while confirming deletion; no further writes made.")
        if remaining.get("expired"):
            return
    raise PublishError("Actions artifact deletion was not confirmed after bounded fresh checks.")


def prune_artifacts(client, before_delete=None):
    # Never touch PR outputs or artifacts from another workflow. The one-day
    # upload retention is the fallback if publication or cleanup is interrupted.
    known = {"solar-macos", "solar-windows", "solar-linux", "solar-release-notes"}
    for artifact in list_all(client, "/actions/artifacts", "artifacts"):
        if artifact.get("name") not in known or artifact.get("expired"):
            continue
        run_id = artifact.get("workflow_run", {}).get("id")
        if not isinstance(run_id, int) or run_id <= 0:
            continue
        run = client.request("GET", f"/actions/runs/{run_id}")
        own_active = str(run_id) == os.environ.get("GITHUB_RUN_ID")
        if (run.get("path") != ".github/workflows/build.yml"
                or run.get("event") not in ("push", "schedule", "workflow_dispatch")
                or (run.get("status") != "completed" and not own_active)):
            continue
        current = client.request("GET", f"/actions/artifacts/{artifact['id']}", missing_ok=True)
        if current is None or current.get("expired"):
            continue
        if (current.get("id") != artifact["id"] or current.get("name") != artifact["name"]
                or current.get("workflow_run", {}).get("id") != run_id):
            raise PublishError("Actions artifact changed before cleanup.")
        if before_delete:
            before_delete()
        client.request("DELETE", f"/actions/artifacts/{artifact['id']}")
        confirm_artifact_deleted(client, current)


def retain_latest(client, current_full_id=None):
    releases = list_all(client, "/releases")
    stable = [release for release in releases if owned_identity(release)
              and owned_identity(release)[0] == "release" and not release.get("draft")]
    latest = max(stable, key=lambda release: version_key(release["tag_name"])) if stable else None
    if latest is not None:
        remote_healthy(client, latest, allow_legacy=latest["id"] != current_full_id,
                       require_android=latest["id"] == current_full_id
                       and ANDROID_MARKER in (latest.get("body") or "").splitlines(),
                       require_bridge=latest["id"] == current_full_id
                       and BRIDGE_MARKER in (latest.get("body") or "").splitlines())
    beta = client.request("GET", release_path("beta"), missing_ok=True)
    if beta is not None:
        remote_healthy(client, beta, allow_legacy=beta["id"] != current_full_id,
                       require_mobile=beta["id"] == current_full_id)
    def check_replacements():
        # A manual edit/deletion outside the serialized native workflow must
        # stop pruning rather than leave the user without verified downloads.
        if latest is not None:
            current = client.request("GET", f"/releases/{latest['id']}", missing_ok=True)
            if current is None or current.get("tag_name") != latest["tag_name"] or owned_identity(current) != owned_identity(latest):
                raise PublishError("Retained stable release changed before cleanup; retention stopped.")
            remote_healthy(client, current, allow_legacy=current["id"] != current_full_id,
                           require_android=current["id"] == current_full_id
                           and ANDROID_MARKER in (current.get("body") or "").splitlines(),
                           require_bridge=current["id"] == current_full_id
                           and BRIDGE_MARKER in (current.get("body") or "").splitlines())
        if beta is not None:
            current_beta = client.request("GET", release_path("beta"), missing_ok=True)
            if current_beta is None or current_beta.get("id") != beta["id"] or owned_identity(current_beta) != owned_identity(beta):
                raise PublishError("Retained beta release changed before cleanup; retention stopped.")
            remote_healthy(client, current_beta, allow_legacy=current_beta["id"] != current_full_id,
                           require_mobile=current_beta["id"] == current_full_id)

    for release in releases:
        identity = owned_identity(release)
        if identity is None:
            continue
        if latest is not None and identity[0] == "release" and version_key(release["tag_name"]) < version_key(latest["tag_name"]):
            delete_owned_release(client, release, before_delete=check_replacements)
        elif identity[0] == "beta" and STAGE.fullmatch(release["tag_name"]) and beta is not None:
            delete_owned_release(client, release, before_delete=check_replacements)
            cleanup_stage_tag(client, release["tag_name"], identity[1])
    # A second copy in Actions is unnecessary after this published candidate
    # and any retained channel have verified downloads.
    if beta is not None or latest is not None:
        prune_artifacts(client, before_delete=check_replacements)


def stable_notes(config, client):
    if config.notes is not None:
        return config.notes
    try:
        return notes_from_changelog(config.version, ROOT / "CHANGELOG.md")
    except PublishError:
        pass
    previous = [release for release in list_all(client, "/releases")
                if owned_identity(release) and owned_identity(release)[0] == "release"
                and not release.get("draft") and version_key(release["tag_name"]) < version_key(config.version)]
    baseline = max(previous, key=lambda release: version_key(release["tag_name"])) if previous else None
    revision = baseline["tag_name"] + ".." + config.commit if baseline else config.commit
    arguments = ["git", "log", "--format=- %s (%h)", "-n", "201" if baseline else "1", revision]
    try:
        result = subprocess.run(arguments, cwd=ROOT, capture_output=True, text=True, check=True, timeout=30).stdout
    except (OSError, subprocess.SubprocessError):
        raise PublishError("Could not generate bounded release notes from the source commits.") from None
    lines = result.splitlines()
    shown, used_bytes = [], 0
    for line in lines[:200]:
        size = len((line + "\n").encode("utf-8"))
        if used_bytes + size > 96 * 1024:
            break
        shown.append(line)
        used_bytes += size
    introduction = "Changes since Solar " + baseline["tag_name"] + ":" if baseline else "Changes in this source commit:"
    fallback = "- Commit subjects exceed the display limit." if lines else "- No source changes."
    notes = introduction + "\n\n" + ("\n".join(shown) or fallback)
    if len(lines) > len(shown):
        notes += f"\n\nShowing the latest {len(shown)} commits within the release-note limit."
    if baseline:
        notes += f"\n\n[Compare changes]({config.server}/{config.repository}/compare/{baseline['tag_name']}...{config.commit})"
    else:
        notes += f"\n\n[Source commit]({config.server}/{config.repository}/commit/{config.commit})"
    return notes


def stable_files_without_android(config, files):
    apk_name = android_name(config.version)
    if apk_name not in files:
        raise PublishError("Stable publication requires the signed Android APK.")
    apk = files.pop(apk_name)
    names = [name for name in files if name != "SHA256SUMS"]
    checksum = config.directory / "SHA256SUMS"
    checksum.write_text("".join(f"{files[name][1]}  {name}\n" for name in names), encoding="ascii")
    files["SHA256SUMS"] = (checksum, file_digest(checksum))
    return apk


def publish_android_sidecar(config, client, apk):
    tag = android_sidecar_tag(config.version)
    directory = config.directory / "android-sidecar"
    directory.mkdir(exist_ok=True)
    apk_name = android_name(config.version)
    destination = directory / apk_name
    if not destination.exists():
        destination.write_bytes(apk[0].read_bytes())
    if file_digest(destination) != apk[1]:
        raise PublishError("Android sidecar package changed while staging.")
    checksum = directory / "SHA256SUMS"
    checksum.write_text(f"{apk[1]}  {apk_name}\n", encoding="ascii")
    files = {apk_name: (destination, apk[1]), "SHA256SUMS": (checksum, file_digest(checksum))}
    body = (f"Signed Android ARM64 APK for Solar {config.version}.\n\n"
            f"Install [`{apk_name}`](https://github.com/rkw6086/solar/releases/download/{tag}/{apk_name}) "
            "and verify it with `SHA256SUMS`. This prerelease keeps the numbered stable release on the "
            "desktop download layout accepted by Solar 2.0.0.\n\n"
            f"Source commit: `{config.commit}`\n")
    release = client.request("GET", release_path(tag), missing_ok=True)
    if release is None:
        release = client.request("POST", "/releases", body={
            "tag_name": tag, "target_commitish": config.commit, "draft": True,
            "prerelease": True, "name": f"Solar {config.version} Android", "body": body,
        })
    if (release.get("tag_name") != tag or release.get("target_commitish") != config.commit
            or not release.get("prerelease") or release.get("draft") not in (True, False)):
        raise PublishError("Existing Android sidecar release does not match this source; left unchanged.")
    found = local_assets(client, release, files)
    if not release.get("draft") and set(found) != set(files):
        raise PublishError("Published Android sidecar is incomplete; it will not be overwritten.")
    for name, (path, _) in files.items():
        if name not in found:
            client.request("POST", f"/releases/{release['id']}/assets?name=" + urllib.parse.quote(name, safe=""), upload=path)
            found = local_assets(client, release, files)
    local_assets(client, release, files, complete=True)
    if release.get("draft"):
        release = client.request("PATCH", f"/releases/{release['id']}", body={"draft": False, "prerelease": True})
    if release.get("draft") or not release.get("prerelease") or release.get("tag_name") != tag:
        raise PublishError("Android sidecar publication was not confirmed.")
    local_assets(client, release, files, complete=True)
    check_tag(client, tag, config.commit)
    return release


def publish_stable(config, client, files, notes, *, bridge=False):
    def check_latest():
        if any(owned_identity(release) and owned_identity(release)[0] == "release" and not release.get("draft")
               and version_key(release["tag_name"]) > version_key(config.version)
               for release in list_all(client, "/releases")):
            raise PublishError("A newer stable release is already published; stale publication stopped.")
    check_latest()
    check_tag(client, config.tag, config.commit)
    body = release_body(config, notes, bridge=bridge)
    release = draft_with_files(config, client, config.tag, body, files)
    require_owned(release, "release", config.commit, config.tag)
    check_tag(client, config.tag, config.commit)
    check_latest()
    if release.get("draft"):
        release = client.request("PATCH", f"/releases/{release['id']}", body={"draft": False})
    require_owned(release, "release", config.commit, config.tag)
    local_assets(client, release, files, complete=True)
    remote_healthy(client, release, allow_legacy=False, require_android=not bridge, require_bridge=bridge)
    check_latest()
    retain_latest(client, current_full_id=release["id"])


def ancestor(client, older, newer):
    if older == newer:
        return True
    comparison = client.request("GET", f"/compare/{older}...{newer}")
    merge_base = comparison.get("merge_base_commit") if isinstance(comparison, dict) else None
    return (isinstance(comparison, dict) and comparison.get("status") == "ahead"
            and comparison.get("behind_by") == 0
            and type(comparison.get("ahead_by")) is int and comparison["ahead_by"] > 0
            and isinstance(merge_base, dict) and merge_base.get("sha") == older)


def beta_baseline(config, client, allow_advance=False):
    client.require_fresh()
    release = client.request("GET", release_path("beta"), missing_ok=True)
    if release is not None:
        identity = owned_identity(release)
        if (identity != ("beta", config.previous_beta) or release.get("draft")
                or (config.previous_beta_release_id is not None and release.get("id") != config.previous_beta_release_id)):
            # Preflight and publication share a lock, but compilation does not.
            # Accept a beta that another completed build legitimately advanced
            # while this one compiled, then bind its exact ID/SHA for cutover.
            if (not allow_advance or identity is None or identity[0] != "beta" or release.get("draft")
                    or identity[1] in (config.previous_beta, config.commit)
                    or type(release.get("id")) is not int or release["id"] <= 0
                    or (config.previous_beta and not ancestor(client, config.previous_beta, identity[1]))
                    or not ancestor(client, identity[1], config.commit)):
                raise PublishError("Published beta changed since this build started; replacement stopped.")
            # Only modern, cryptographically verified Solar downloads qualify
            # for rebasing. A manually labelled or foreign release is untouched.
            remote_healthy(client, release, allow_legacy=False)
            client.require_fresh()
    return release


def publish_beta(config, client, files, notes):
    # A retry after an unknown PATCH outcome must recognize the already promoted
    # exact files. A manual rebuild of the same SHA may intentionally have new
    # signing timestamps, so matching source identity alone is insufficient.
    existing = client.request("GET", release_path("beta"), missing_ok=True)
    if existing is not None and owned_identity(existing) == ("beta", config.commit) and not existing.get("draft"):
        try:
            local_assets(client, existing, files, complete=True)
        except AssetMismatch:
            if config.previous_beta != config.commit:
                raise PublishError("A different beta for this source is already published; stale retry stopped.") from None
        else:
            remote_healthy(client, existing, allow_legacy=False, require_mobile=True)
            if existing.get("name") != BETA_NAME:
                existing = client.request("PATCH", f"/releases/{existing['id']}", body={"name": BETA_NAME})
            retain_latest(client, current_full_id=existing["id"])
            return
    baseline = beta_baseline(config, client, allow_advance=True)
    if baseline is not None:
        config = replace(config, previous_beta=owned_identity(baseline)[1],
                         previous_beta_release_id=baseline["id"])
        client.adopt(config)
    stage_tag = f"beta-stage-{config.commit}-{stage_fingerprint(files)}"
    body = release_body(config, notes)
    # Bind the prior alias to this verified candidate so a later workflow can
    # recognize an interrupted cutover without treating an orphan ref as owned.
    stage_body = (body + f"\n\n<!-- solar-beta-transition:v1 previous={config.previous_beta or 'none'} "
                  + f"release={config.previous_beta_release_id or 'none'} -->")
    stage = draft_with_files(config, client, stage_tag, stage_body, files)
    if stage.get("draft"):
        stage = client.request("PATCH", f"/releases/{stage['id']}", body={"draft": False})
    require_owned(stage, "beta", config.commit, stage_tag)
    local_assets(client, stage, files, complete=True)
    remote_healthy(client, stage, allow_legacy=False, require_mobile=True)
    # The new public staged download is healthy before removing any old beta
    # assets. The beta URL can briefly be
    # absent during this verified cutover; numeric version tags never move.
    latest = beta_baseline(config, client)
    if (baseline or {}).get("id") != (latest or {}).get("id"):
        raise PublishError("Beta identity changed during staging; replacement stopped.")
    with client.cutover():
        if latest is not None:
            delete_owned_release(client, latest)
        old_tag = client.request("GET", tag_path("beta"), missing_ok=True)
        if old_tag is not None:
            old_commit = old_tag.get("commit", {}).get("sha")
            if old_commit not in (config.previous_beta, config.commit):
                raise PublishError("Rolling beta tag changed unexpectedly; cutover stopped.")
            if old_commit != config.commit:
                delete_beta_tag(client, "beta", old_commit)
            # An interrupted promotion can already have installed this alias.
            elif old_tag.get("object", {}).get("type") != "commit":
                raise PublishError("Rolling aliases must use lightweight source tags.")
        stage = client.request("GET", f"/releases/{stage['id']}")
        require_owned(stage, "beta", config.commit, stage_tag)
        release = client.request("PATCH", f"/releases/{stage['id']}", body={
            "tag_name": "beta", "target_commitish": config.commit, "name": BETA_NAME,
            "body": body, "draft": False, "prerelease": True,
        })
        require_owned(release, "beta", config.commit, "beta")
        local_assets(client, release, files, complete=True)
        remote_healthy(client, release, allow_legacy=False, require_mobile=True)
    try:
        client.require_fresh()
        cleanup_stage_tag(client, stage_tag, config.commit)
        retain_latest(client, current_full_id=release["id"])
    except StaleBeta:
        print("Solar Beta is published; newer main source deferred optional cleanup.")


def publish(config, client=None):
    files = release_files(config)
    client = client or GitHub(config)
    if config.channel == "beta":
        client = FreshBetaClient(config, client)
    try:
        if config.channel == "beta":
            client.require_fresh()
        notes = config.notes if config.channel == "beta" else stable_notes(config, client)
        if not notes or not notes.strip() or len(notes.encode("utf-8")) > 128 * 1024:
            raise PublishError("Nonempty bounded release notes are required.")
        bridge = False
        apk = None
        if config.channel == "release":
            bridge = needs_android_bridge(client)
            if bridge:
                apk = stable_files_without_android(config, files)
        files = create_update_files(config, files, notes)
        if config.channel == "beta":
            publish_beta(config, client, files, notes)
        elif bridge:
            publish_android_sidecar(config, client, apk)
            publish_stable(config, client, files, notes, bridge=True)
        else:
            publish_stable(config, client, files, notes)
    except StaleBeta:
        print("Skipped outdated beta work; newer main source takes precedence.")
        return None
    except UpdateError as error:
        raise PublishError(str(error)) from None
    return config.server + "/" + config.repository + "/releases/tag/" + config.tag


def main():
    try:
        url = publish(Config.from_env(os.environ))
        if url:
            print("Verified release published: " + url)
        if os.environ.get("GITHUB_OUTPUT"):
            with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
                output.write("published=" + ("true" if url else "false") + "\n")
                output.write("release_url=" + (url or "") + "\n")
    except PublishError as error:
        print("Solar release publication failed: " + str(error), file=sys.stderr)
        return 1
    except (OSError, ValueError, TypeError, KeyError):
        print("Solar release publication failed; draft retained. Check files and API availability.", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
