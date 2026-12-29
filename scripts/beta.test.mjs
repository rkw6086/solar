import test from 'node:test';
import assert from 'node:assert/strict';
import { previousBeta, betaNeedsBuild, completePackageInventory, taggedReleaseNotes, packageNames, mobileNames,
  androidName, updateNames, updateMarker, PACKAGE_MARKER, MOBILE_MARKER, ANDROID_MARKER } from './ci/release-channels.mjs';

const SHA = 'a'.repeat(40);
const OLD = 'b'.repeat(40);
const currentBeta = (commit = SHA) => ({
  tag_name: 'beta', prerelease: true, draft: false, target_commitish: commit,
  body: `Notes\n\n<!-- solar-beta:v1 commit=${commit} -->\n${PACKAGE_MARKER}\n${updateMarker(`beta_${commit}`)}`,
  assets: [...[...packageNames(`beta_${commit}`), `Solar_beta_${commit}_aarch64.app.tar.gz`, ...updateNames(`beta_${commit}`)].map(name => ({ name, size: 1234 })), { name: 'SHA256SUMS', size: 100 }],
});

const mobileBeta = (commit = SHA) => {
  const desktop = currentBeta(commit);
  return {
    ...desktop,
    body: desktop.body + '\n' + MOBILE_MARKER,
    assets: [...desktop.assets, ...mobileNames(`beta_${commit}`).map(name => ({ name, size: 2048 }))],
  };
};

test('only a complete owned same-source push beta is skipped', () => {
  const beta = mobileBeta();
  const tag = { commit: { sha: SHA } };
  assert.equal(betaNeedsBuild('push', beta, tag, SHA), false);
  assert.equal(betaNeedsBuild('workflow_dispatch', beta, tag, SHA), true);
  assert.equal(betaNeedsBuild('push', beta, null, SHA), true);
  assert.equal(betaNeedsBuild('push', beta, { commit: { sha: OLD } }, SHA), true);
  assert.equal(betaNeedsBuild('push', mobileBeta(OLD), tag, SHA), true);
  assert.equal(betaNeedsBuild('push', { ...beta, assets: beta.assets.slice(0, 1) }, tag, SHA), true);
  assert.equal(betaNeedsBuild('push', { ...beta, assets: beta.assets.map(a => ({ ...a, size: 0 })) }, tag, SHA), true);
  assert.equal(betaNeedsBuild('push', { ...beta, target_commitish: OLD }, tag, SHA), true);
  for (const patch of [{ draft: true }, { prerelease: false }, { tag_name: 'different' }, { body: 'Manual beta' },
    { body: `${beta.body}\n${beta.body}` }]) {
    assert.throws(() => previousBeta({ ...beta, ...patch }), /left unchanged/);
  }
});

test('a complete desktop-only beta can be recovered and is rebuilt to add mobile downloads', () => {
  const beta = currentBeta();
  const identity = `beta_${SHA}`;
  assert.equal(completePackageInventory(beta, identity, { allowLegacy: true }), true);
  assert.equal(betaNeedsBuild('push', beta, { commit: { sha: SHA } }, SHA), true);
});

test('mobile beta inventory grants only the exact marked Android and Simulator pair', () => {
  const beta = mobileBeta();
  const identity = `beta_${SHA}`;
  assert.equal(completePackageInventory(beta, identity, { allowLegacy: true }), true);
  for (const invalid of [
    { ...beta, body: beta.body.replace(MOBILE_MARKER, '') },
    { ...beta, body: beta.body.replace('ios-simulator -->', 'ios-device -->') },
    { ...beta, body: beta.body.replace(MOBILE_MARKER, 'Quoted marker ' + MOBILE_MARKER) },
    { ...beta, body: beta.body + '\n' + MOBILE_MARKER },
    { ...beta, body: beta.body.replace(PACKAGE_MARKER, '') },
    { ...beta, body: beta.body.replace(updateMarker(identity), '') },
    { ...beta, assets: beta.assets.slice(0, -1) },
    { ...beta, assets: [...beta.assets.slice(0, -1), beta.assets.at(-2)] },
    { ...beta, assets: [...beta.assets.slice(0, -1), { name: 'Solar_ios.ipa', size: 1024 }] },
    { ...beta, assets: [...beta.assets.slice(0, -1), { ...beta.assets.at(-1), size: 512 * 1024 * 1024 + 1 }] },
  ]) {
    assert.equal(completePackageInventory(invalid, identity, { allowLegacy: true }), false);
    assert.equal(betaNeedsBuild('push', invalid, { commit: { sha: SHA } }, SHA), true);
  }
});

test('numbered releases retain the existing desktop inventory', () => {
  const identity = '1.0.3';
  const release = {
    body: `${PACKAGE_MARKER}\n${updateMarker(identity)}`,
    assets: [...packageNames(identity), `Solar_${identity}_aarch64.app.tar.gz`, ...updateNames(identity), 'SHA256SUMS']
      .map(name => ({ name, size: 1234 })),
  };
  assert.equal(completePackageInventory(release, identity), true);
  release.body += '\n' + MOBILE_MARKER;
  release.assets.push(...mobileNames(identity).map(name => ({ name, size: 1234 })));
  assert.equal(completePackageInventory(release, identity), false);
});

test('numbered releases accept the exact marked Android APK without the Simulator archive', () => {
  const identity = '2.0.1';
  const release = {
    body: `${PACKAGE_MARKER}\n${ANDROID_MARKER}\n${updateMarker(identity)}`,
    assets: [...packageNames(identity), `Solar_${identity}_aarch64.app.tar.gz`, androidName(identity),
      ...updateNames(identity), 'SHA256SUMS'].map(name => ({ name, size: 1234 })),
  };
  assert.equal(completePackageInventory(release, identity), true);
  for (const invalid of [
    { ...release, body: release.body.replace(ANDROID_MARKER, '') },
    { ...release, body: release.body.replace(ANDROID_MARKER, MOBILE_MARKER) },
    { ...release, assets: release.assets.filter(asset => asset.name !== androidName(identity)) },
    { ...release, assets: [...release.assets, { name: `Solar_${identity}_ios-simulator.zip`, size: 1234 }] },
  ]) {
    assert.equal(completePackageInventory(invalid, identity), false);
  }
});

test('notes include every commit after the highest reachable numbered tag', () => {
  const commands = [];
  const commits = Array.from({ length: 301 }, (_, i) => i + ' title\u0001');
  commits[0] = '0000000 Fix notes <!-- solar-beta:v1 commit=example -->';
  const git = (...args) => {
    commands.push(args);
    if (args[0] === 'tag') return '1.0.10\n1.0.9\n2.0.0-rc.1\nbeta\nnightly\nbeta-stage-test';
    const offset = Number(args[3].slice('--skip='.length));
    return commits.slice(offset, offset + 256).join('\n');
  };
  const notes = taggedReleaseNotes({ sha: SHA, git,
    server: new URL('https://github.com'), repository: 'rkw6086/solar' });
  assert.deepEqual(commands[0], ['tag', '--merged', SHA, '--list']);
  assert.ok(commands.slice(1).every(command => command[4] === '1.0.10..' + SHA));
  assert.equal(commands.length, 3);
  assert.match(notes, /Changes since Solar 1\.0\.10/);
  assert.match(notes, /- 300 title/);
  assert.ok(notes.includes('compare/1.0.10...' + SHA));
  assert.doesNotMatch(notes, /\u0001|<!--/);
});

test('stable notes exclude the releasing tag and link overflow to the full comparison', () => {
  const git = (...args) => args[0] === 'tag' ? '1.0.10\n1.0.9\n1.0.8' : '123abc ' + '•'.repeat(499);
  const notes = taggedReleaseNotes({ sha: SHA, version: '1.0.10', git,
    server: new URL('https://github.com'), repository: 'rkw6086/solar', maxBytes: 500 });
  assert.match(notes, /Changes since Solar 1\.0\.9/);
  assert.match(notes, /full history/);
  assert.ok(notes.includes('compare/1.0.9...' + SHA));
  assert.ok(Buffer.byteLength(notes) <= 500);
});

test('the first numbered release includes the source history', () => {
  const git = (...args) => {
    if (args[0] === 'tag') return '1.0.0\nbeta';
    assert.equal(args[4], SHA);
    return '123abc Start Solar';
  };
  const notes = taggedReleaseNotes({ sha: SHA, version: '1.0.0', git,
    server: new URL('https://github.com'), repository: 'rkw6086/solar' });
  assert.match(notes, /Start Solar/);
  assert.ok(notes.includes('commits/' + SHA));
});

test('legacy macOS-only beta rebuilds to add the other platforms', () => {
  const beta = currentBeta();
  beta.body = beta.body.replace(`\n${PACKAGE_MARKER}`, '');
  beta.body = beta.body.replace(`\n${updateMarker(`beta_${SHA}`)}`, '');
  beta.assets = [beta.assets[0], beta.assets.at(-1)];
  assert.equal(completePackageInventory(beta, `beta_${SHA}`, { allowLegacy: true }), true);
  assert.equal(betaNeedsBuild('push', beta, { commit: { sha: SHA } }, SHA), true);
});

test('legacy complete beta without signed updates is rebuilt once', () => {
  const beta = currentBeta();
  beta.body = beta.body.replace(`\n${updateMarker(`beta_${SHA}`)}`, '');
  beta.assets = beta.assets.filter(asset => packageNames(`beta_${SHA}`).includes(asset.name) || asset.name === 'SHA256SUMS');
  assert.equal(completePackageInventory(beta, `beta_${SHA}`, { allowLegacy: true }), true);
  assert.equal(betaNeedsBuild('push', beta, { commit: { sha: SHA } }, SHA), true);
});
