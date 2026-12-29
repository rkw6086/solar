"""Exercise channel replacement and retention without network or real credentials."""
import copy
import base64
from dataclasses import replace
import hashlib
import importlib.util
import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
import urllib.error
import urllib.parse

SPEC = importlib.util.spec_from_file_location("publish_github_release", Path(__file__).with_name("publish-github-release.py"))
MODULE = importlib.util.module_from_spec(SPEC)
import sys
sys.modules[SPEC.name] = MODULE
SPEC.loader.exec_module(MODULE)


class FakeGitHub:
    def __init__(self, config):
        self.config = config
        self.releases = {}
        self.asset_lists = {}
        self.tags = {config.version: config.commit}
        self.head = config.commit
        self.calls = []
        self.downloads = []
        self.events = []
        self.verified_asset_digests = {}
        self.artifacts = {}
        self.runs = {}
        self.next_release = 10
        self.next_asset = 1
        self.tag_reads = 0
        self.move_tag = False
        self.fail_upload_after_save = None
        self.fail_promote_after_save = False
        self.fail_download = None
        self.before_request = None
        self.unindexed_tags = set()
        self.ancestry = set()

    @property
    def release(self):
        return next((r for r in self.releases.values() if r['tag_name'] == self.config.tag), None)

    @release.setter
    def release(self, value):
        self.releases[value['id']] = value
        self.asset_lists.setdefault(value['id'], [])
        self.next_release = max(self.next_release, value['id'] + 1)

    @property
    def stored(self):
        return self.asset_lists[self.release['id']]

    def generated_release(self, draft=True):
        return {'id': 10, 'draft': draft, 'prerelease': False,
                'tag_name': self.config.tag, 'target_commitish': self.config.commit,
                'body': MODULE.release_body(self.config, '- Fixture release.')}

    def store(self, path, data=None, release_id=None):
        payload = path.read_bytes() if data is None else data
        release_id = self.release['id'] if release_id is None else release_id
        return self.store_bytes(release_id, path.name, payload)

    def store_bytes(self, release_id, name, payload):
        asset = {'id': self.next_asset, 'name': name, 'size': len(payload),
                 'browser_download_url': 'https://github.com/asset/' + str(self.next_asset),
                 'payload': payload}
        self.next_asset += 1
        self.asset_lists.setdefault(release_id, []).append(asset)
        return asset

    def add_release(self, tag, commit, channel='release', draft=False, data=b'old verified image'):
        config = replace(self.config, tag=tag, commit=commit, channel=channel,
                         version=tag if channel == 'release' else self.config.version)
        release = {'id': self.next_release, 'tag_name': tag, 'target_commitish': commit,
                   'draft': draft, 'prerelease': channel == 'beta',
                   'body': (MODULE.release_body(config, '- Test release.')
                            .replace('\n' + MODULE.PACKAGE_MARKER, '')
                            .replace('\n' + MODULE.MOBILE_MARKER, '')
                            .replace('\n' + MODULE.ANDROID_MARKER, '')
                            .replace('\n' + MODULE.manifest_marker('beta_' + commit if channel == 'beta' else tag), ''))}
        self.next_release += 1
        self.releases[release['id']] = release
        self.tags[tag] = commit
        name = f'Solar_beta_{commit}_aarch64.dmg' if channel == 'beta' else f'Solar_{tag}_aarch64.dmg'
        self.store_bytes(release['id'], name, data)
        self.store_bytes(release['id'], 'SHA256SUMS',
                         (hashlib.sha256(data).hexdigest() + '  ' + name + '\n').encode())
        return release

    def request(self, method, path, body=None, upload=None, missing_ok=False):
        self.calls.append((method, path))
        self.events.append((method, path))
        if self.before_request:
            self.before_request(method, path, body)
        parsed = urllib.parse.urlsplit(path)
        route = urllib.parse.unquote(parsed.path)
        params = urllib.parse.parse_qs(parsed.query)
        parts = route.strip('/').split('/')
        def page(values):
            limit = int(params.get('limit', ['50'])[0])
            offset = (int(params.get('page', ['1'])[0]) - 1) * limit
            return copy.deepcopy(values[offset:offset + limit])
        def missing():
            if missing_ok:
                return None
            raise MODULE.MissingResource('Missing fake resource')
        if route == '/branches/main':
            return {'commit': {'id': self.head}}
        if route.startswith('/compare/'):
            older, newer = route.removeprefix('/compare/').split('...')
            ahead = (older, newer) in self.ancestry
            return {'status': 'ahead' if ahead else 'diverged', 'behind_by': 0 if ahead else 1,
                    'ahead_by': 1, 'merge_base_commit': {'sha': older if ahead else 'f' * 40}}
        if parts[0] == 'tags':
            tag = parts[1]
            if tag not in self.tags:
                return missing()
            if method == 'DELETE':
                if tag in self.unindexed_tags:
                    raise MODULE.MissingResource('Unindexed fake tag')
                del self.tags[tag]
                return None
            self.tag_reads += 1
            sha = 'b' * 40 if self.move_tag and self.tag_reads > 1 else self.tags[tag]
            return {'name': tag, 'commit': {'sha': sha}, 'object': {'type': 'commit', 'sha': sha}}
        if route == '/releases' and method == 'GET':
            return page(list(self.releases.values()))
        if route == '/releases' and method == 'POST':
            self.tags.setdefault(body['tag_name'], body['target_commitish'])
            value = {'id': self.next_release, **copy.deepcopy(body)}
            self.next_release += 1
            self.releases[value['id']] = value
            self.asset_lists[value['id']] = []
            return copy.deepcopy(value)
        if parts[:2] == ['releases', 'tags']:
            value = next((r for r in self.releases.values() if r['tag_name'] == parts[2]), None)
            return copy.deepcopy(value) if value else missing()
        if parts[0] == 'releases' and len(parts) >= 2:
            rid = int(parts[1])
            if rid not in self.releases:
                return missing()
            if len(parts) == 3 and parts[2] == 'assets':
                if method == 'GET':
                    return page([{k:v for k,v in a.items() if k != 'payload'} for a in self.asset_lists[rid]])
                if method == 'POST':
                    asset = self.store(upload, release_id=rid)
                    if self.fail_upload_after_save == upload.name:
                        self.fail_upload_after_save = None
                        raise MODULE.PublishError('Simulated lost upload response')
                    return {k:v for k,v in asset.items() if k != 'payload'}
            if method == 'GET':
                return copy.deepcopy(self.releases[rid])
            if method == 'DELETE':
                del self.releases[rid]
                del self.asset_lists[rid]
                return None
            if method == 'PATCH':
                if 'tag_name' in body:
                    self.tags[body['tag_name']] = body['target_commitish']
                self.releases[rid].update(copy.deepcopy(body))
                if body.get('tag_name') == 'beta' and self.fail_promote_after_save:
                    self.fail_promote_after_save = False
                    raise MODULE.PublishError('Simulated lost promotion response')
                return copy.deepcopy(self.releases[rid])
        if parts[:2] == ['actions', 'artifacts']:
            if len(parts) == 2:
                return {'artifacts': page(list(self.artifacts.values()))}
            aid = int(parts[2])
            if aid not in self.artifacts:
                return missing()
            if method == 'DELETE':
                del self.artifacts[aid]
                return None
            return copy.deepcopy(self.artifacts[aid])
        if parts[:2] == ['actions', 'runs']:
            return copy.deepcopy(self.runs[int(parts[2])])
        raise AssertionError((method, path))

    def payload(self, url):
        return next(a['payload'] for assets in self.asset_lists.values()
                    for a in assets if a['browser_download_url'] == url)

    def download_digest(self, url, expected_size):
        if self.fail_download == url:
            raise MODULE.PublishError('Simulated download failure')
        payload = self.payload(url)
        assert expected_size == len(payload)
        self.downloads.append(url)
        self.events.append(('download', url))
        return hashlib.sha256(payload).hexdigest()

    def download_bytes(self, url, limit):
        payload = self.payload(url)
        assert len(payload) <= limit
        self.downloads.append(url)
        self.events.append(('download', url))
        return payload


class PublishTests(unittest.TestCase):
    def setUp(self):
        import signed_updates
        def signature(data):
            return base64.b64encode(b'untrusted comment: fixture\n' + hashlib.sha256(data).hexdigest().encode()).decode()
        def verify(data, encoded):
            if encoded.strip() != signature(data):
                raise signed_updates.UpdateError('Invalid fixture signature')
        for name, implementation in [('sign_file', lambda path, version: signature(path.read_bytes())),
                                     ('verify_file', lambda path, encoded: verify(path.read_bytes(), encoded)),
                                     ('verify_signature', verify)]:
            active = patch.object(signed_updates, name, side_effect=implementation)
            active.start()
            self.addCleanup(active.stop)
        self.temp = tempfile.TemporaryDirectory()
        self.directory = Path(self.temp.name)
        self.config = MODULE.Config('0.1.3', '0.1.3', self.directory,
                                    'https://github.com', 'rkw6086/solar', 'a' * 40, 'dummy-token',
                                    notes='- Signed macOS release.')
        self.make_files(self.config)
        self.client = FakeGitHub(self.config)

    def tearDown(self):
        self.temp.cleanup()

    def make_files(self, config, data=b'signed-and-notarized-test-image'):
        identity = 'beta_' + config.commit if config.channel == 'beta' else config.version
        names = MODULE.payload_names(identity)
        if config.channel == 'beta':
            names += MODULE.mobile_names(identity)
        elif config.channel == 'release':
            names += (MODULE.android_name(identity),)
        self.packages = [self.directory / name for name in names]
        self.dmg = self.packages[0]
        for index, path in enumerate(self.packages):
            path.write_bytes(data + bytes([index]))
        self.sums = self.directory / 'SHA256SUMS'
        self.sums.write_text(''.join(hashlib.sha256(path.read_bytes()).hexdigest() + '  ' + path.name + '\n' for path in self.packages))

    def beta(self, previous='b' * 40):
        self.config = replace(self.config, tag='beta', channel='beta', previous_beta=previous)
        self.make_files(self.config)
        self.client.config = self.config
        if previous:
            return self.client.add_release('beta', previous, channel='beta')

    def signed_beta(self, commit, *, mobile=False):
        directory = self.directory / ('signed-' + commit)
        directory.mkdir()
        config = replace(self.config, directory=directory, tag='beta', channel='beta', commit=commit)
        identity = 'beta_' + commit
        names = MODULE.payload_names(identity)
        if mobile:
            names += MODULE.mobile_names(identity)
        for name in names:
            (directory / name).write_bytes(('signed fixture ' + name).encode())
        (directory / 'SHA256SUMS').write_text(''.join(
            hashlib.sha256((directory / name).read_bytes()).hexdigest() + '  ' + name + '\n'
            for name in names))
        files = {name: (directory / name, MODULE.file_digest(directory / name))
                 for name in (*names, 'SHA256SUMS')}
        MODULE.create_update_files(config, files, '- A previously published beta.')
        release = self.client.add_release('beta', commit, channel='beta')
        release['body'] = MODULE.release_body(config, '- A previously published beta.')
        if not mobile:
            release['body'] = release['body'].replace('\n' + MODULE.MOBILE_MARKER, '')
        self.client.asset_lists[release['id']] = []
        for path, _ in files.values():
            self.client.store(path, release_id=release['id'])
        return release

    def publish(self):
        return MODULE.publish(self.config, self.client)

    def mutations(self):
        return [call for call in self.client.calls if call[0] != 'GET']

    def test_creates_draft_verifies_both_assets_then_publishes(self):
        url = self.publish()
        self.assertEqual(url, 'https://github.com/rkw6086/solar/releases/tag/0.1.3')
        self.assertFalse(self.client.release['draft'])
        self.assertIn('- Signed macOS release.', self.client.release['body'])
        self.assertIn(MODULE.ANDROID_MARKER, self.client.release['body'].splitlines())
        self.assertNotIn(MODULE.MOBILE_MARKER, self.client.release['body'])
        self.assertNotIn('iOS Simulator', self.client.release['body'])
        self.assertIn('docs/mobile.md#switching-from-an-android-debug-build', self.client.release['body'])
        self.assertEqual(set(a['name'] for a in self.client.stored), {path.name for path in self.packages} | {'SHA256SUMS', *MODULE.update_names(self.config.version)})
        self.assertIn(MODULE.android_name(self.config.version), {a['name'] for a in self.client.stored})
        self.assertEqual([call[0] for call in self.mutations()], ['POST'] * 10 + ['PATCH'])
        publication = self.client.events.index(('PATCH', '/releases/10'))
        self.assertEqual(sum(kind == 'download' for kind, _ in self.client.events[:publication]), 9)

    def test_bad_local_checksum_never_calls_server(self):
        self.sums.write_text('0' * 64 + '  ' + self.dmg.name + '\n')
        with self.assertRaisesRegex(MODULE.PublishError, 'SHA256SUMS'):
            self.publish()
        self.assertEqual(self.client.calls, [])

    def test_missing_platform_package_never_calls_server(self):
        self.packages[1].unlink()
        with self.assertRaises(MODULE.PublishError):
            self.publish()
        self.assertEqual(self.client.calls, [])

    def test_corrupt_linux_package_never_calls_server(self):
        next(path for path in self.packages if path.name.endswith('.AppImage')).write_bytes(b'corrupt AppImage')
        with self.assertRaisesRegex(MODULE.PublishError, 'SHA256SUMS'):
            self.publish()
        self.assertEqual(self.client.calls, [])

    def test_legacy_mac_only_release_is_recognized_for_retention(self):
        old = self.client.add_release('0.1.2', 'b' * 40)
        self.assertEqual(len(MODULE.remote_healthy(self.client, old)), 2)
        old['body'] += '\n' + MODULE.PACKAGE_MARKER
        with self.assertRaisesRegex(MODULE.PublishError, 'inventory'):
            MODULE.remote_healthy(self.client, old)

    def test_beta_stage_identity_changes_for_non_macos_package(self):
        original = MODULE.stage_fingerprint(MODULE.release_files(self.config))
        self.packages[1].write_bytes(b'new Windows installer')
        self.sums.write_text(''.join(hashlib.sha256(path.read_bytes()).hexdigest() + '  ' + path.name + '\n' for path in self.packages))
        self.assertNotEqual(original, MODULE.stage_fingerprint(MODULE.release_files(self.config)))

    def test_current_candidate_cannot_downgrade_to_legacy_during_cleanup(self):
        old = self.client.add_release('0.1.2', 'b' * 40)
        def remove_packages(method, path, body):
            if method == 'GET' and path == f'/releases/{old["id"]}':
                self.client.before_request = None
                current = self.client.release
                # Simulate a manual replacement with a valid legacy pair, even
                # removing the current inventory marker. This must not permit
                # deleting the known-good previous release.
                current['body'] = current['body'].replace('\n' + MODULE.PACKAGE_MARKER, '')
                self.client.asset_lists[current['id']] = []
                self.client.store(self.dmg, release_id=current['id'])
                self.client.store_bytes(current['id'], 'SHA256SUMS',
                    (hashlib.sha256(self.dmg.read_bytes()).hexdigest() + '  ' + self.dmg.name + '\n').encode())
        self.client.before_request = remove_packages
        with self.assertRaisesRegex(MODULE.PublishError, 'inventory'):
            self.publish()
        self.assertIn(old['id'], self.client.releases)
        self.assertFalse(any(method == 'DELETE' for method, _ in self.client.calls))

    def test_empty_release_notes_never_call_server(self):
        with self.assertRaisesRegex(MODULE.PublishError, 'notes'):
            MODULE.publish(replace(self.config, notes='  '), self.client)
        self.assertEqual(self.client.calls, [])

    def test_rejects_symlink_asset(self):
        original = self.directory / 'other.dmg'
        self.dmg.rename(original)
        self.dmg.symlink_to(original)
        with self.assertRaises(MODULE.PublishError):
            self.publish()
        self.assertEqual(self.client.calls, [])

    def test_resumes_matching_draft_without_duplicate_asset(self):
        self.client.release = self.client.generated_release()
        self.client.store(self.dmg)
        self.publish()
        self.assertEqual(len(self.client.stored), 9)
        self.assertEqual(sum('/assets?' in path for _, path in self.mutations()), 8)

    def test_lost_upload_response_resumes_existing_bytes(self):
        self.client.fail_upload_after_save = self.sums.name
        with self.assertRaises(MODULE.PublishError):
            self.publish()
        self.assertTrue(self.client.release['draft'])
        self.assertEqual(len(self.client.stored), 7)
        self.publish()
        self.assertFalse(self.client.release['draft'])
        self.assertEqual(len(self.client.stored), 9)

    def test_foreign_draft_remains_untouched(self):
        self.client.release = self.client.generated_release()
        self.client.release['body'] = 'Manually prepared release'
        with self.assertRaisesRegex(MODULE.PublishError, 'left unchanged'):
            self.publish()
        self.assertEqual(self.mutations(), [])

    def test_mismatching_asset_is_not_replaced(self):
        self.client.release = self.client.generated_release()
        self.client.store(self.dmg, b'x' * self.dmg.stat().st_size)
        with self.assertRaisesRegex(MODULE.PublishError, 'checksum differs'):
            self.publish()
        self.assertEqual(self.mutations(), [])

    def test_duplicate_assets_remain_unpublished(self):
        self.client.release = self.client.generated_release()
        self.client.store(self.dmg)
        self.client.store(self.dmg)
        with self.assertRaisesRegex(MODULE.PublishError, 'duplicate'):
            self.publish()
        self.assertEqual(self.mutations(), [])

    def test_completed_matching_release_is_idempotent(self):
        self.client.release = self.client.generated_release(draft=False)
        prepared = MODULE.create_update_files(self.config, MODULE.release_files(self.config), self.config.notes)
        for path, _digest in prepared.values():
            self.client.store(path)
        self.publish()
        self.assertEqual(self.mutations(), [])

    def test_published_incomplete_release_is_never_modified(self):
        self.client.release = self.client.generated_release(draft=False)
        self.client.store(self.dmg)
        with self.assertRaisesRegex(MODULE.PublishError, 'incomplete|missing'):
            self.publish()
        self.assertEqual(self.mutations(), [])

    def test_tag_moved_during_upload_leaves_draft(self):
        self.client.move_tag = True
        with self.assertRaisesRegex(MODULE.PublishError, 'expected commit'):
            self.publish()
        self.assertTrue(self.client.release['draft'])
        self.assertFalse(any(method == 'PATCH' for method, _ in self.client.calls))

    def test_stable_replacement_deletes_old_downloads_but_preserves_numeric_tags(self):
        old = self.client.add_release('0.1.2', 'b' * 40)
        self.publish()
        self.assertNotIn(old['id'], self.client.releases)
        self.assertEqual(self.client.tags['0.1.2'], 'b' * 40)
        delete = self.client.events.index(('DELETE', f"/releases/{old['id']}"))
        new_id = self.client.release['id']
        new_urls = {a['browser_download_url'] for a in self.client.asset_lists[new_id]}
        self.assertTrue(new_urls <= {url for kind, url in self.client.events[:delete] if kind == 'download'})
        self.assertEqual(len(self.client.releases), 1)

    def test_failed_new_upload_preserves_previous_stable(self):
        old = self.client.add_release('0.1.2', 'b' * 40)
        self.client.fail_upload_after_save = self.dmg.name
        with self.assertRaises(MODULE.PublishError):
            self.publish()
        self.assertIn(old['id'], self.client.releases)
        self.assertEqual(len(self.client.asset_lists[old['id']]), 2)
        self.assertFalse(any(method == 'DELETE' for method, _ in self.client.calls))

    def test_stale_stable_version_does_not_mutate_newer_release(self):
        newest = self.client.add_release('0.2.0', 'c' * 40)
        with self.assertRaisesRegex(MODULE.PublishError, 'newer stable'):
            self.publish()
        self.assertIn(newest['id'], self.client.releases)
        self.assertEqual(self.mutations(), [])

    def test_newer_stable_appearing_during_upload_blocks_publication(self):
        previous = self.client.add_release('0.1.2', 'b' * 40)
        def concurrent_publish(method, path, body):
            if method == 'POST' and '/assets?' in path:
                self.client.before_request = None
                self.client.add_release('0.2.0', 'c' * 40)
        self.client.before_request = concurrent_publish
        with self.assertRaisesRegex(MODULE.PublishError, 'newer stable'):
            self.publish()
        self.assertIn(previous['id'], self.client.releases)
        self.assertTrue(self.client.release['draft'])
        self.assertFalse(any(method == 'DELETE' for method, _ in self.client.calls))

    def test_manual_or_foreign_older_release_is_retained(self):
        foreign = self.client.add_release('0.1.0', 'b' * 40)
        foreign['body'] = 'Manually maintained downloads'
        self.publish()
        self.assertIn(foreign['id'], self.client.releases)

    def test_unrecognized_old_attachment_stops_retention(self):
        old = self.client.add_release('0.1.2', 'b' * 40)
        self.client.store_bytes(old['id'], 'manual-notes.txt', b'not managed by Solar')
        with self.assertRaisesRegex(MODULE.PublishError, 'unrecognized attachments'):
            self.publish()
        self.assertIn(old['id'], self.client.releases)

    def test_beta_replaces_verified_release_and_only_moves_beta_tag(self):
        self.client.add_release('0.1.3', self.config.commit)
        old = self.beta()
        self.publish()
        beta = self.client.release
        self.assertFalse(beta['draft'])
        self.assertTrue(beta['prerelease'])
        self.assertEqual(beta['target_commitish'], self.config.commit)
        self.assertEqual(beta['name'], 'Solar Beta')
        self.assertEqual(self.client.tags['beta'], self.config.commit)
        self.assertEqual(self.client.tags['0.1.3'], self.config.commit)
        self.assertNotIn(old['id'], self.client.releases)
        self.assertEqual(set(r['tag_name'] for r in self.client.releases.values()), {'0.1.3', 'beta'})
        self.assertIn(MODULE.MOBILE_MARKER, beta['body'].splitlines())
        self.assertIn(f'/blob/{self.config.commit}/docs/mobile.md#switching-from-an-android-debug-build', beta['body'])
        self.assertIn('**Owner connected**', beta['body'])
        self.assertIn('install the desktop package from Assets once to resume automatic updates', beta['body'])
        assets = {asset['name']: asset for asset in self.client.stored}
        self.assertEqual(set(assets), {path.name for path in self.packages}
                         | {'SHA256SUMS', *MODULE.update_names('beta_' + self.config.commit)})
        for name in MODULE.mobile_names('beta_' + self.config.commit):
            self.assertIn(hashlib.sha256(assets[name]['payload']).hexdigest().encode() + b'  ' + name.encode(),
                          assets['SHA256SUMS']['payload'].splitlines())
        delete = self.client.events.index(('DELETE', f"/releases/{old['id']}"))
        self.assertGreater(sum(kind == 'download' for kind, _ in self.client.events[:delete]), 1)

    def test_missing_or_corrupt_android_package_is_rejected_before_remote_writes(self):
        apk = self.directory / MODULE.android_name(self.config.version)
        raw = apk.read_bytes()
        apk.unlink()
        with self.assertRaisesRegex(MODULE.PublishError, 'package file'):
            self.publish()
        apk.write_bytes(b'corrupt android package')
        with self.assertRaisesRegex(MODULE.PublishError, 'SHA256SUMS'):
            self.publish()
        apk.write_bytes(raw)
        self.assertEqual(self.client.calls, [])

    def published_pre_android_stable(self, tag='0.1.2', commit='b' * 40):
        directory = self.directory / ('pre-android-' + tag)
        directory.mkdir()
        config = replace(self.config, directory=directory, tag=tag, version=tag, commit=commit, channel='release')
        names = MODULE.payload_names(tag)
        for name in names:
            (directory / name).write_bytes(('pre-android ' + name).encode())
        (directory / 'SHA256SUMS').write_text(''.join(
            hashlib.sha256((directory / name).read_bytes()).hexdigest() + '  ' + name + '\n' for name in names))
        files = {name: (directory / name, MODULE.file_digest(directory / name)) for name in (*names, 'SHA256SUMS')}
        MODULE.create_update_files(config, files, '- A previously published stable.')
        release = self.client.add_release(tag, commit)
        release['body'] = MODULE.release_body(config, '- A previously published stable.').replace(
            '\n' + MODULE.ANDROID_MARKER, '')
        self.client.asset_lists[release['id']] = []
        for path, _ in files.values():
            self.client.store(path, release_id=release['id'])
        return release

    def solar_200_accepts_stable(self, release):
        assets = list(self.client.asset_lists[release['id']])
        body = release.get('body') or ''
        tag = release['tag_name']
        commit = release['target_commitish']
        if (release.get('draft') or release.get('prerelease') or not MODULE.VERSION.fullmatch(tag)
                or body.count(f'<!-- solar-release:v1 tag={tag} commit={commit} -->') != 1
                or '<!-- solar-beta:' in body or '<!-- solar-beta-transition:' in body
                or body.count('<!-- solar-mobile:') != 0
                or len(assets) != 8):
            return False
        expected = {*MODULE.payload_names(tag), *MODULE.update_names(tag), 'SHA256SUMS'}
        names = {asset['name'] for asset in assets}
        marker = MODULE.manifest_marker(tag)
        return (names == expected and body.count('<!-- solar-update:') == 1 and marker in body
                and all(asset['browser_download_url'] for asset in assets))

    def test_bridge_release_keeps_the_solar_200_desktop_inventory(self):
        previous = self.published_pre_android_stable()
        self.assertTrue(MODULE.needs_android_bridge(self.client))
        self.publish()
        release = self.client.release
        sidecar = next(item for item in self.client.releases.values()
                       if item['tag_name'] == MODULE.android_sidecar_tag(self.config.version))
        self.assertTrue(self.solar_200_accepts_stable(release))
        self.assertNotIn(MODULE.android_name(self.config.version), {asset['name'] for asset in self.client.stored})
        self.assertNotIn('<!-- solar-mobile:', release['body'])
        self.assertIn(MODULE.BRIDGE_MARKER, release['body'].splitlines())
        self.assertIn(f'/releases/tag/{sidecar["tag_name"]}', release['body'])
        self.assertIn(MODULE.android_name(self.config.version), release['body'])
        self.assertTrue(sidecar['prerelease'])
        self.assertFalse(sidecar['draft'])
        self.assertEqual({asset['name'] for asset in self.client.asset_lists[sidecar['id']]},
                         {MODULE.android_name(self.config.version), 'SHA256SUMS'})
        self.assertNotIn(previous['id'], self.client.releases)
        self.assertFalse(self.solar_200_accepts_stable({**release, 'body': release['body'] + '\n' + MODULE.ANDROID_MARKER}))
        MODULE.remote_healthy(self.client, release, allow_legacy=False, require_bridge=True)

    def test_release_after_the_bridge_publishes_the_apk_on_the_stable_assets(self):
        self.published_pre_android_stable()
        self.publish()
        bridge = self.client.release
        self.config = replace(self.config, version='0.1.4', tag='0.1.4')
        self.client.config = self.config
        self.client.tags['0.1.4'] = self.config.commit
        self.make_files(self.config)
        self.publish()
        current = self.client.release
        self.assertEqual(current['tag_name'], '0.1.4')
        self.assertIn(MODULE.ANDROID_MARKER, current['body'].splitlines())
        self.assertIn(MODULE.android_name('0.1.4'), {asset['name'] for asset in self.client.stored})
        self.assertNotIn(bridge['id'], self.client.releases)
        self.assertTrue(any(item['tag_name'] == MODULE.android_sidecar_tag('0.1.3')
                            for item in self.client.releases.values()))

    def test_stable_android_release_requires_exact_signed_package_inventory(self):
        self.publish()
        release = self.client.release
        original = release['body']
        MODULE.remote_healthy(self.client, release, allow_legacy=False, require_android=True)
        for changed in (
            original.replace(MODULE.PACKAGE_MARKER + '\n', ''),
            original.replace(MODULE.ANDROID_MARKER + '\n', ''),
            original.replace(MODULE.ANDROID_MARKER + '\n', MODULE.MOBILE_MARKER + '\n'),
            original + '\n' + MODULE.ANDROID_MARKER,
        ):
            with self.subTest(body=changed):
                release['body'] = changed
                with self.assertRaises(MODULE.PublishError):
                    MODULE.remote_healthy(self.client, release, require_android=True)
        release['body'] = original
        missing = next(asset for asset in self.client.stored if asset['name'] == MODULE.android_name(self.config.version))
        self.client.stored.remove(missing)
        with self.assertRaisesRegex(MODULE.PublishError, 'exact package inventory'):
            MODULE.remote_healthy(self.client, release, require_android=True)

    def test_missing_or_corrupt_mobile_package_is_rejected_before_remote_writes(self):
        self.beta()
        for path in self.packages[-2:]:
            raw = path.read_bytes()
            with self.subTest(name=path.name):
                path.unlink()
                with self.assertRaisesRegex(MODULE.PublishError, 'package file'):
                    self.publish()
                path.write_bytes(b'corrupt mobile package')
                with self.assertRaisesRegex(MODULE.PublishError, 'SHA256SUMS'):
                    self.publish()
                path.write_bytes(raw)
        self.assertEqual(self.client.calls, [])

    def test_mobile_release_requires_exact_signed_package_inventory(self):
        self.beta()
        self.publish()
        release = self.client.release
        original = release['body']
        for changed in (
            original.replace(MODULE.PACKAGE_MARKER + '\n', ''),
            original.replace(MODULE.MOBILE_MARKER + '\n', ''),
            original.replace(MODULE.MOBILE_MARKER + '\n', '<!-- solar-mobile:v1 platforms=android -->\n'),
            original + '\n' + MODULE.MOBILE_MARKER,
            '\n'.join(line for line in original.splitlines() if not line.startswith('<!-- solar-update:')),
        ):
            with self.subTest(body=changed):
                release['body'] = changed
                with self.assertRaises(MODULE.PublishError):
                    MODULE.remote_healthy(self.client, release, require_mobile=True)
        release['body'] = original
        mobile_name = MODULE.mobile_names('beta_' + self.config.commit)[0]
        missing = next(asset for asset in self.client.stored if asset['name'] == mobile_name)
        self.client.stored.remove(missing)
        with self.assertRaisesRegex(MODULE.PublishError, 'exact package inventory'):
            MODULE.remote_healthy(self.client, release, require_mobile=True)

    def test_next_beta_can_retire_a_previous_verified_mobile_release(self):
        self.beta(None)
        previous = 'b' * 40
        old = self.signed_beta(previous, mobile=True)
        self.config = replace(self.config, previous_beta=previous, previous_beta_release_id=old['id'])
        self.client.config = self.config
        self.publish()
        self.assertNotIn(old['id'], self.client.releases)
        self.assertEqual(self.client.release['target_commitish'], self.config.commit)
        MODULE.remote_healthy(self.client, self.client.release, require_mobile=True)

    def test_first_beta_can_publish_without_previous_beta(self):
        self.beta(None)
        self.publish()
        self.assertEqual(self.client.release['tag_name'], 'beta')
        self.assertEqual(self.client.tags['beta'], self.config.commit)

    def test_beta_with_failed_stage_upload_keeps_old_downloads_and_tag(self):
        old = self.beta()
        self.client.fail_upload_after_save = self.dmg.name
        with self.assertRaises(MODULE.PublishError):
            self.publish()
        self.assertIn(old['id'], self.client.releases)
        self.assertEqual(self.client.tags['beta'], 'b' * 40)
        self.assertFalse(any(method == 'DELETE' for method, _ in self.client.calls))

    def test_beta_stale_main_or_changed_previous_release_cannot_replace(self):
        for change in ('head', 'beta'):
            with self.subTest(change=change):
                self.client = FakeGitHub(self.config)
                old = self.beta()
                if change == 'head':
                    self.client.head = 'c' * 40
                else:
                    old['target_commitish'] = 'c' * 40
                if change == 'head':
                    self.assertIsNone(self.publish())
                else:
                    with self.assertRaises(MODULE.PublishError):
                        self.publish()
                self.assertIn(old['id'], self.client.releases)
                self.assertEqual(self.mutations(), [])

    def test_main_advancing_after_staged_beta_preserves_old_beta(self):
        old = self.beta()
        def move_main(method, path, body):
            if method == 'PATCH' and body == {'draft': False}:
                self.client.head = 'c' * 40
        self.client.before_request = move_main
        self.assertIsNone(self.publish())
        self.assertIn(old['id'], self.client.releases)
        self.assertEqual(self.client.tags['beta'], 'b' * 40)
        self.assertFalse(any(method == 'DELETE' for method, _ in self.client.calls))

    def test_stale_beta_skips_before_signing_or_any_remote_mutation(self):
        old = self.beta()
        self.client.head = 'c' * 40
        self.assertIsNone(self.publish())
        self.assertEqual(self.mutations(), [])
        self.assertIn(old['id'], self.client.releases)
        for name in MODULE.update_names('beta_' + self.config.commit):
            self.assertFalse((self.directory / name).exists())

    def test_main_advancing_during_stage_upload_stops_further_writes(self):
        old = self.beta()
        def move_main(method, path, body):
            if method == 'POST' and '/assets?' in path:
                self.client.before_request = None
                self.client.head = 'c' * 40
        self.client.before_request = move_main
        self.assertIsNone(self.publish())
        self.assertIn(old['id'], self.client.releases)
        self.assertEqual(self.client.tags['beta'], 'b' * 40)
        self.assertEqual(sum(method == 'POST' and '/assets?' in path for method, path in self.client.calls), 1)
        self.assertFalse(any(method in ('DELETE', 'PATCH') for method, _ in self.client.calls))

    def test_main_advancing_immediately_before_cutover_preserves_old_beta(self):
        old = self.beta()
        reads = 0
        def move_main(method, path, body):
            nonlocal reads
            if method == 'GET' and path == '/releases/tags/beta':
                reads += 1
                if reads == 3:
                    self.client.head = 'c' * 40
        self.client.before_request = move_main
        self.assertIsNone(self.publish())
        self.assertIn(old['id'], self.client.releases)
        self.assertEqual(self.client.tags['beta'], 'b' * 40)
        self.assertFalse(any(method == 'DELETE' for method, _ in self.client.calls))

    def test_main_advancing_during_cutover_still_completes_coherent_beta(self):
        old = self.beta()
        def move_main(method, path, body):
            if method == 'DELETE' and path == f'/releases/{old["id"]}':
                self.client.before_request = None
                self.client.head = 'c' * 40
        self.client.before_request = move_main
        self.assertEqual(self.publish(), 'https://github.com/rkw6086/solar/releases/tag/beta')
        self.assertNotIn(old['id'], self.client.releases)
        self.assertEqual(self.client.tags['beta'], self.config.commit)
        self.assertEqual(self.client.release['target_commitish'], self.config.commit)
        self.assertEqual(self.client.release['name'], 'Solar Beta')
        MODULE.remote_healthy(self.client, self.client.release, allow_legacy=False)
        # The coherent public beta survives; optional stage cleanup waits for
        # the next fresh publisher after main has advanced.
        self.assertTrue(any(tag.startswith('beta-stage-') for tag in self.client.tags))

    def test_newer_verified_previous_beta_can_be_adopted_after_build(self):
        old = self.beta()
        self.config = replace(self.config, previous_beta_release_id=old['id'])
        self.client.config = self.config
        del self.client.releases[old['id']]
        del self.client.asset_lists[old['id']]
        newer = self.signed_beta('c' * 40)
        self.client.ancestry.update({('b' * 40, 'c' * 40), ('c' * 40, self.config.commit)})
        stage_bodies = []
        def capture_stage(method, path, body):
            if method == 'POST' and path == '/releases':
                stage_bodies.append(body['body'])
        self.client.before_request = capture_stage
        self.publish()
        self.assertNotIn(newer['id'], self.client.releases)
        self.assertEqual(self.client.tags['beta'], self.config.commit)
        self.assertEqual(self.client.config.previous_beta, 'c' * 40)
        self.assertEqual(self.client.config.previous_beta_release_id, newer['id'])
        self.assertIn(f"previous={'c' * 40} release={newer['id']}", stage_bodies[0])

    def test_first_build_adopts_a_verified_beta_published_while_it_built(self):
        self.beta(None)
        newer = self.signed_beta('c' * 40)
        self.client.ancestry.add(('c' * 40, self.config.commit))
        self.publish()
        self.assertNotIn(newer['id'], self.client.releases)
        self.assertEqual(self.client.tags['beta'], self.config.commit)

    def test_exact_beta_retry_normalizes_the_public_beta_name(self):
        self.beta()
        self.publish()
        release_id = self.client.release['id']
        self.client.release['name'] = 'Solar Nightly Beta'
        self.client.calls.clear()
        self.publish()
        self.assertEqual(self.client.release['id'], release_id)
        self.assertEqual(self.client.release['name'], 'Solar Beta')
        self.assertEqual(self.mutations(), [('PATCH', f'/releases/{release_id}')])

    def test_unverified_or_diverged_previous_beta_is_never_adopted(self):
        for change in ('unsigned', 'diverged', 'foreign'):
            with self.subTest(change=change):
                self.client = FakeGitHub(self.config)
                self.beta()
                old = self.client.release
                del self.client.releases[old['id']]
                del self.client.asset_lists[old['id']]
                if change == 'unsigned':
                    newer = self.client.add_release('beta', 'c' * 40, channel='beta')
                else:
                    newer = self.signed_beta(('d' if change == 'foreign' else 'e') * 40)
                if change != 'diverged':
                    self.client.ancestry.update({('b' * 40, newer['target_commitish']),
                                                 (newer['target_commitish'], self.config.commit)})
                if change == 'foreign':
                    newer['body'] = 'Manually maintained beta downloads'
                with self.assertRaises(MODULE.PublishError):
                    self.publish()
                self.assertIn(newer['id'], self.client.releases)
                self.assertEqual(self.client.tags['beta'], newer['target_commitish'])
                self.assertEqual(self.mutations(), [])

    def test_concurrent_beta_replacement_after_staging_is_not_removed(self):
        old = self.beta()
        def replace_beta(method, path, body):
            if method == 'PATCH' and body == {'draft': False}:
                self.client.before_request = None
                old['target_commitish'] = 'c' * 40
                old['body'] = '<!-- solar-beta:v1 commit=' + 'c' * 40 + ' -->'
                self.client.tags['beta'] = 'c' * 40
        self.client.before_request = replace_beta
        with self.assertRaisesRegex(MODULE.PublishError, 'changed since'):
            self.publish()
        self.assertIn(old['id'], self.client.releases)
        self.assertEqual(self.client.tags['beta'], 'c' * 40)
        self.assertFalse(any(method == 'DELETE' for method, _ in self.client.calls))

    def test_beta_lost_promotion_response_is_idempotently_reconciled(self):
        self.beta()
        self.client.fail_promote_after_save = True
        with self.assertRaises(MODULE.PublishError):
            self.publish()
        self.assertEqual(self.client.release['target_commitish'], self.config.commit)
        self.publish()
        self.assertEqual(len([r for r in self.client.releases.values() if r['tag_name'] == 'beta']), 1)

    def test_beta_retry_reuses_the_alias_left_by_an_interrupted_promotion(self):
        self.beta()
        def interrupt_after_the_alias_is_created(method, path, body):
            if method == 'PATCH' and body.get('tag_name') == 'beta':
                self.client.tags['beta'] = self.config.commit
                raise MODULE.PublishError('Simulated lag confirming recreated beta alias')
        self.client.before_request = interrupt_after_the_alias_is_created
        with self.assertRaisesRegex(MODULE.PublishError, 'lag confirming'):
            self.publish()
        stage, = self.client.releases.values()
        self.assertFalse(stage['draft'])
        self.assertIsNone(self.client.release)

        self.client.before_request = None
        self.client.calls.clear()
        self.publish()
        self.assertEqual(self.client.release['id'], stage['id'])
        self.assertEqual(self.client.tags['beta'], self.config.commit)
        self.assertNotIn(('DELETE', '/tags/beta'), self.mutations())
        self.assertFalse(any(method == 'POST' for method, _ in self.mutations()))

    def test_same_commit_different_beta_bytes_require_current_baseline(self):
        self.beta(self.config.commit)
        self.publish()
        self.assertEqual(self.client.payload(self.client.stored[0]['browser_download_url']), self.dmg.read_bytes())

    def test_stale_retry_of_same_beta_commit_cannot_overwrite_different_bytes(self):
        self.beta(self.config.commit)
        self.config = replace(self.config, previous_beta='b' * 40)
        self.client.config = self.config
        with self.assertRaisesRegex(MODULE.PublishError, 'stale retry'):
            self.publish()
        self.assertEqual(self.mutations(), [])

    def test_retained_download_removed_concurrently_stops_old_release_deletion(self):
        old = self.client.add_release('0.1.2', 'b' * 40)
        current = self.client.add_release('0.1.3', self.config.commit)
        def remove_replacement(method, path, body):
            if method == 'GET' and path == f'/releases/{old["id"]}':
                self.client.before_request = None
                del self.client.releases[current['id']]
                del self.client.asset_lists[current['id']]
        self.client.before_request = remove_replacement
        with self.assertRaisesRegex(MODULE.PublishError, 'stable release changed'):
            MODULE.retain_latest(self.client)
        self.assertIn(old['id'], self.client.releases)
        self.assertFalse(any(method == 'DELETE' for method, _ in self.client.calls))

    def test_unknown_beta_tag_prevents_cutover_without_removing_foreign_tag(self):
        self.beta(None)
        self.client.tags['beta'] = 'd' * 40
        with self.assertRaisesRegex(MODULE.PublishError, 'tag changed unexpectedly'):
            self.publish()
        self.assertEqual(self.client.tags['beta'], 'd' * 40)
        self.assertFalse(any(method == 'DELETE' for method, _ in self.client.calls))

    def test_unhealthy_beta_blocks_retention_of_old_stable(self):
        old = self.client.add_release('0.1.2', 'b' * 40)
        self.client.add_release('0.1.3', self.config.commit)
        beta = self.client.add_release('beta', 'c' * 40, channel='beta')
        self.client.asset_lists[beta['id']].pop()
        with self.assertRaises(MODULE.PublishError):
            MODULE.retain_latest(self.client)
        self.assertIn(old['id'], self.client.releases)
        self.assertFalse(any(method == 'DELETE' for method, _ in self.client.calls))

    def test_changelog_extracts_only_the_exact_version(self):
        path = self.directory / 'CHANGELOG.md'
        path.write_text('# Changelog\n\n## [Unreleased]\nPending.\n\n## [0.1.3] - 2026-11-17\n\n- First release.\n\n## [0.1.2]\nOlder release.\n')
        self.assertEqual(MODULE.notes_from_changelog('0.1.3', path), '- First release.')

    def test_changelog_rejects_missing_empty_and_duplicate_sections(self):
        path = self.directory / 'CHANGELOG.md'
        for text in ('## [0.1.4]\nOther\n', '## [0.1.3]\n\n## [0.1.2]\nOlder\n', '## [0.1.3]\nOne\n## [0.1.3]\nTwo\n'):
            with self.subTest(text=text), self.assertRaises(MODULE.PublishError):
                path.write_text(text)
                MODULE.notes_from_changelog('0.1.3', path)


    def test_config_requires_trusted_github_context(self):
        env = {'SOLAR_RELEASE_VERSION':'0.1.3', 'SOLAR_BUILD_CHANNEL':'release', 'SOLAR_RELEASE_SHA':'a'*40,
               'SOLAR_RELEASE_DIR':str(self.directory), 'GITHUB_SERVER_URL':'https://github.com',
               'SOLAR_PUBLICATION_DATE':'2026-11-30T00:00:00Z',
               'GITHUB_REPOSITORY':'rkw6086/solar', 'GITHUB_TOKEN':'dummy-token',
               'GITHUB_EVENT_NAME':'push', 'GITHUB_REF':'refs/tags/0.1.3'}
        self.assertNotIn('dummy-token', repr(MODULE.Config.from_env(env)))
        for update in ({'GITHUB_SERVER_URL':'https://github.example'}, {'GITHUB_REPOSITORY':'stranger/solar'},
                       {'SOLAR_RELEASE_VERSION':'00.1.3'}, {'SOLAR_RELEASE_SHA':'0'*40},
                       {'GITHUB_EVENT_NAME':'pull_request'}, {'GITHUB_REF':'refs/heads/main'},
                       {'GITHUB_API_URL':'https://evil.example'}, {'GITHUB_TOKEN':'bad token'}):
            with self.subTest(update=update), self.assertRaises(MODULE.PublishError):
                MODULE.Config.from_env({**env, **update})
        beta = {**env, 'SOLAR_BUILD_CHANNEL':'beta', 'GITHUB_EVENT_NAME':'workflow_dispatch',
                'GITHUB_REF':'refs/heads/main','SOLAR_BETA_ID':'a'*40,
                'SOLAR_PREVIOUS_BETA_SHA':'b'*40,'SOLAR_PREVIOUS_BETA_RELEASE_ID':'12'}
        self.assertEqual(MODULE.Config.from_env(beta).previous_beta_release_id,12)
        with self.assertRaises(MODULE.PublishError):
            MODULE.Config.from_env({**beta,'SOLAR_PREVIOUS_BETA_RELEASE_ID':''})
        with self.assertRaises(MODULE.PublishError):
            MODULE.Config.from_env({**beta, 'GITHUB_EVENT_NAME':'schedule'})
        event = self.directory / 'push-event.json'
        payload = {'deleted':False, 'ref':'refs/heads/main', 'after':'a'*40}
        event.write_text(json.dumps(payload))
        pushed = {**beta, 'GITHUB_EVENT_NAME':'push', 'GITHUB_SHA':'a'*40, 'GITHUB_EVENT_PATH':str(event)}
        self.assertEqual(MODULE.Config.from_env(pushed).tag, 'beta')
        for changed in ({'deleted':True}, {'deleted':None}, {'ref':'refs/heads/other'}, {'after':'c'*40}):
            event.write_text(json.dumps({**payload, **changed}))
            with self.subTest(changed=changed), self.assertRaises(MODULE.PublishError):
                MODULE.Config.from_env(pushed)
        event.write_text(json.dumps(payload))
        with self.assertRaises(MODULE.PublishError):
            MODULE.Config.from_env({**pushed, 'GITHUB_SHA':'c'*40})
        with self.assertRaises(MODULE.PublishError):
            MODULE.Config.from_env({**pushed, 'GITHUB_EVENT_PATH':str(self.directory/'missing')})

    def test_skipped_beta_is_a_successful_cli_outcome_without_release_url(self):
        output = self.directory / 'github-output'
        with patch.dict(MODULE.os.environ, {'GITHUB_OUTPUT':str(output)}), \
                patch.object(MODULE.Config, 'from_env', return_value=self.config), \
                patch.object(MODULE, 'publish', return_value=None):
            self.assertEqual(MODULE.main(), 0)
        self.assertEqual(output.read_text(), 'published=false\nrelease_url=\n')

    def test_initial_beta_cleans_only_exact_github_workflow_archives(self):
        self.beta(None)
        for i, name in enumerate(['solar-macos','solar-release-notes','other','solar-macos','solar-macos'],1):
            self.client.artifacts[i]={'id':i,'name':name,'expired':False,'workflow_run':{'id':i}}
            self.client.runs[i]={'status':'completed','event':'workflow_dispatch','path':'.github/workflows/build.yml'}
        self.client.runs[4]['event']='pull_request'
        self.client.runs[5]['path']='unrelated.yml'
        self.client.runs[1]['event']='schedule'  # Historical nightly artifacts remain eligible.
        self.publish()
        self.assertEqual(set(self.client.artifacts),{3,4,5})

    def test_windows_and_linux_transfer_archives_are_removed_after_publication(self):
        self.beta(None)
        for identifier, name in enumerate(['solar-windows', 'solar-linux'], 1):
            self.client.artifacts[identifier] = {'id': identifier, 'name': name, 'expired': False,
                                               'workflow_run': {'id': identifier}}
            self.client.runs[identifier] = {'status': 'completed', 'event': 'workflow_dispatch',
                                            'path': '.github/workflows/build.yml'}
        self.publish()
        self.assertEqual(self.client.artifacts, {})

    def test_beta_same_source_changed_record_rejects_stale_candidate(self):
        old=self.beta()
        self.config=replace(self.config,previous_beta_release_id=old['id']+1)
        self.client.config=self.config
        with self.assertRaisesRegex(MODULE.PublishError,'changed since'):
            self.publish()
        self.assertEqual(self.mutations(),[])

    def test_draft_download_uses_asset_api_and_does_not_forward_token(self):
        data=self.dmg.read_bytes()
        class Response(io.BytesIO):
            def __enter__(self): return self
            def __exit__(self,*args): self.close()
        class Opener:
            def __init__(self): self.calls=[]
            def open(self,request,timeout):
                self.calls.append(request)
                if len(self.calls)==1:
                    raise urllib.error.HTTPError(request.full_url,302,'redirect',{'Location':'https://storage.example/signed'},None)
                return Response(data)
        opener=Opener(); client=MODULE.GitHub(self.config,opener)
        client.asset_ids['https://github.com/download/draft']=123
        result=client.download_digest('https://github.com/download/draft',len(data))
        self.assertEqual(result,hashlib.sha256(data).hexdigest())
        self.assertEqual(opener.calls[0].full_url,'https://api.github.com/repos/rkw6086/solar/releases/assets/123')
        self.assertEqual(opener.calls[0].get_header('Authorization'),'Bearer dummy-token')
        self.assertIsNone(opener.calls[1].get_header('Authorization'))

    def test_transport_lists_authenticated_drafts_instead_of_by_tag(self):
        client=MODULE.GitHub(self.config)
        called=[]
        def request(method,path,body=None,upload=None,missing_ok=False):
            called.append(path)
            if path.startswith('/releases?'):return [{'id':7,'tag_name':'0.1.3','draft':True}]
            if path=='/releases/7':return {'id':7,'tag_name':'0.1.3','draft':True}
            self.fail('unexpected endpoint '+path)
        client.api_request=request
        self.assertTrue(client.release_for_tag('0.1.3')['draft'])
        self.assertFalse(any('/releases/tags/' in path for path in called))

    def test_tag_deletion_rejects_foreign_source_and_numbered_tags(self):
        client=MODULE.GitHub(self.config)
        client.tag=lambda *args,**kwargs:{'commit':{'sha':'f'*40},'object':{'type':'commit','sha':'f'*40}}
        with self.assertRaises(MODULE.PublishError):client.request('DELETE','/tags/beta')
        with self.assertRaises(MODULE.PublishError):client.lease_tag('0.1.3','a'*40,None)



    def test_explicit_stage_tag_exists_before_draft_creation(self):
        client=MODULE.GitHub(self.config)
        name='beta-stage-'+self.config.commit+'-0123456789abcdef'
        events=[]
        client.tag=lambda *args,**kwargs:None
        client.lease_tag=lambda *args:events.append(('lease',args))
        client.api_request=lambda *args,**kwargs:events.append(('api',args)) or {'id':7}
        client.request('POST','/releases',body={'tag_name':name,'target_commitish':self.config.commit,'draft':True})
        self.assertEqual(events[0],('lease',(name,None,self.config.commit)))
        self.assertEqual(events[1][1][:2],('POST','/releases'))

    def test_rolling_tag_uses_an_exact_git_lease_without_credentials_in_args(self):
        client=MODULE.GitHub(self.config)
        reads=iter([{'commit':{'sha':self.config.commit}}])
        client.tag=lambda *args,**kwargs:next(reads)
        seen=[]
        def run(args,**kwargs):
            seen.append((args,kwargs))
            return type('Result',(),{'returncode':0})()
        with patch.object(MODULE.subprocess,'run',run):
            client.lease_tag('beta','b'*40,self.config.commit)
        args,kwargs=seen[0]
        self.assertIn('--force-with-lease=refs/tags/beta:'+'b'*40,args)
        self.assertIn(self.config.commit+':refs/tags/beta',args)
        self.assertNotIn('dummy-token',' '.join(args))
        self.assertEqual(kwargs['env']['SOLAR_PUBLISH_TOKEN'],'dummy-token')

    def test_rolling_tag_reads_bypass_cached_refs(self):
        client = MODULE.GitHub(self.config)
        for tag in ('beta', f'beta-stage-{self.config.commit}-0123456789abcdef', self.config.version):
            with self.subTest(tag=tag), patch.object(client, 'api_request', return_value={
                'ref': 'refs/tags/' + tag, 'object': {'type': 'commit', 'sha': self.config.commit},
            }) as api:
                self.assertEqual(client.tag(tag)['commit']['sha'], self.config.commit)
                client.tag(tag)
                first, second = [urllib.parse.urlsplit(call.args[1]) for call in api.call_args_list]
                self.assertEqual(first.path, '/git/ref/tags/' + tag)
                if tag == self.config.version:
                    self.assertEqual(first.query, '')
                    self.assertEqual(first, second)
                else:
                    self.assertTrue(first.query.startswith('solar_ref_check='))
                    self.assertNotEqual(first.query, second.query)

    def test_rolling_tag_waits_for_lagging_reads_without_repeating_the_push(self):
        for expected, target, replies in (
            (None, self.config.commit, (None, None, self.config.commit)),
            ('b' * 40, None, ('b' * 40, 'b' * 40, None)),
            ('b' * 40, self.config.commit, ('b' * 40, None, self.config.commit)),
        ):
            client = MODULE.GitHub(self.config)
            reads = [None if sha is None else {'commit': {'sha': sha}} for sha in replies]
            with self.subTest(expected=expected, target=target), \
                    patch.object(client, 'tag', side_effect=reads) as tag, \
                    patch.object(MODULE.subprocess, 'run') as push, \
                    patch.object(MODULE.time, 'sleep') as sleep:
                push.return_value.returncode = 0
                client.lease_tag('beta', expected, target)
                push.assert_called_once()
                self.assertEqual(tag.call_count, 3)
                self.assertEqual([call.args[0] for call in sleep.call_args_list], [0.5, 1])

    def test_rolling_tag_confirmation_stops_on_conflict_or_exhausted_retry(self):
        for observed, reads, message in (
            ('d' * 40, 1, 'changed after the update'),
            ('b' * 40, 6, 'not confirmed after waiting'),
        ):
            client = MODULE.GitHub(self.config)
            with self.subTest(observed=observed), \
                    patch.object(client, 'tag', return_value={'commit': {'sha': observed}}) as tag, \
                    patch.object(MODULE.subprocess, 'run') as push, \
                    patch.object(MODULE.time, 'sleep'):
                push.return_value.returncode = 0
                with self.assertRaisesRegex(MODULE.PublishError, message):
                    client.lease_tag('beta', 'b' * 40, self.config.commit)
                push.assert_called_once()
                self.assertEqual(tag.call_count, reads)

    def test_asset_upload_uses_binary_github_upload_endpoint(self):
        class Response(io.BytesIO):
            def __enter__(self): return self
            def __exit__(self,*args): self.close()
        class Opener:
            def __init__(self): self.calls=[]; self.payload=None
            def open(self,request,timeout):
                self.calls.append(request)
                self.payload=request.data.read()
                return Response(b'{"id":10}')
        opener=Opener(); client=MODULE.GitHub(self.config,opener)
        result=client.api_request('POST','/releases/7/assets?name='+self.dmg.name,upload=self.dmg)
        self.assertEqual(result,{'id':10})
        self.assertTrue(opener.calls[0].full_url.startswith('https://uploads.github.com/repos/rkw6086/solar/'))
        self.assertEqual(opener.payload,self.dmg.read_bytes())
        self.assertEqual(opener.calls[0].get_header('Content-length'),str(self.dmg.stat().st_size))



    def artifact_cleanup_with_lag(self, replies):
        artifact = {'id': 42, 'name': 'solar-macos', 'expired': False, 'workflow_run': {'id': 123}}
        self.client.artifacts[42] = copy.deepcopy(artifact)
        self.client.runs[123] = {'status': 'completed', 'event': 'workflow_dispatch', 'path': '.github/workflows/build.yml'}
        original = self.client.request
        calls = []
        pending = iter(replies)
        def request(method, path, body=None, upload=None, missing_ok=False):
            calls.append((method, path))
            if method == 'GET' and path.startswith('/actions/artifacts/42?solar_delete_check='):
                return next(pending)
            return original(method, path, body, upload, missing_ok)
        self.client.request = request
        return artifact, calls

    def test_artifact_cleanup_waits_for_fresh_deletion_without_repeating_delete(self):
        stale = {'id': 42, 'name': 'solar-macos', 'expired': False, 'workflow_run': {'id': 123}}
        _, calls = self.artifact_cleanup_with_lag([copy.deepcopy(stale), copy.deepcopy(stale), None])
        with patch.object(MODULE.time, 'sleep') as sleep:
            MODULE.prune_artifacts(self.client)
        self.assertEqual(sum(method == 'DELETE' for method, _ in calls), 1)
        reads = [path for method, path in calls if method == 'GET' and 'solar_delete_check=' in path]
        self.assertEqual(len(reads), 3)
        self.assertEqual(len(set(reads)), 3)
        self.assertEqual([call.args[0] for call in sleep.call_args_list], [0.5, 1])

    def test_artifact_cleanup_accepts_expiry_after_a_stale_read(self):
        stale = {'id': 42, 'name': 'solar-macos', 'expired': False, 'workflow_run': {'id': 123}}
        expired = {**stale, 'expired': True}
        _, calls = self.artifact_cleanup_with_lag([stale, expired])
        with patch.object(MODULE.time, 'sleep'):
            MODULE.prune_artifacts(self.client)
        self.assertEqual(sum(method == 'DELETE' for method, _ in calls), 1)

    def test_artifact_cleanup_fails_after_bounded_persistent_visibility(self):
        stale = {'id': 42, 'name': 'solar-macos', 'expired': False, 'workflow_run': {'id': 123}}
        _, calls = self.artifact_cleanup_with_lag([copy.deepcopy(stale) for _ in range(6)])
        with patch.object(MODULE.time, 'sleep') as sleep:
            with self.assertRaisesRegex(MODULE.PublishError, 'not confirmed after bounded fresh checks'):
                MODULE.prune_artifacts(self.client)
        self.assertEqual(sum(method == 'DELETE' for method, _ in calls), 1)
        self.assertEqual(sum('solar_delete_check=' in path for _, path in calls), 6)
        self.assertEqual(sleep.call_count, 5)

    def test_artifact_cleanup_stops_if_identity_changes_even_when_expired(self):
        stale = {'id': 42, 'name': 'solar-macos', 'expired': False, 'workflow_run': {'id': 123}}
        for change in [{'id': 43}, {'name': 'unrelated'}, {'workflow_run': {'id': 999}}]:
            with self.subTest(change=change):
                _, calls = self.artifact_cleanup_with_lag([{**stale, **change, 'expired': True}])
                with patch.object(MODULE.time, 'sleep'):
                    with self.assertRaisesRegex(MODULE.PublishError, 'identity changed'):
                        MODULE.prune_artifacts(self.client)
                self.assertEqual(sum(method == 'DELETE' for method, _ in calls), 1)

    def test_authenticated_api_reads_disable_intermediary_caching(self):
        class Response(io.BytesIO):
            def __enter__(self): return self
            def __exit__(self,*args): self.close()
        class Opener:
            def __init__(self): self.request = None
            def open(self, request, timeout):
                self.request = request
                return Response(b'{}')
        opener = Opener()
        client = MODULE.GitHub(self.config, opener)
        client.api_request('GET', '/actions/artifacts/42?solar_delete_check=unique')
        self.assertEqual(opener.request.get_header('Cache-control'), 'no-cache')
        self.assertEqual(opener.request.get_header('Pragma'), 'no-cache')
        self.assertTrue(opener.request.full_url.endswith('?solar_delete_check=unique'))


if __name__ == '__main__':
    unittest.main()
