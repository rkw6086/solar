// Pure release-channel helpers shared by GitHub validation and tests.
import { compareVersions } from '../release.mjs';

const MARKER = /<!-- solar-beta:v1 commit=([0-9a-f]{40})(?: [^>\r\n]*)? -->/g;
const NUMBERED_TAG = /^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$/;

export function previousBeta(current) {
  if (!current) return '';
  const matches = typeof current.body === 'string' ? [...current.body.matchAll(MARKER)] : [];
  if (matches.length !== 1 || current.tag_name !== 'beta' || current.draft || !current.prerelease) {
    throw new Error('The existing beta does not match Solar’s rolling release; left unchanged.');
  }
  return matches[0][1];
}

export const PACKAGE_MARKER = '<!-- solar-packages:v1 platforms=macos,windows,linux -->';
export const MOBILE_MARKER = '<!-- solar-mobile:v1 platforms=android,ios-simulator -->';
export const ANDROID_MARKER = '<!-- solar-mobile:v1 platforms=android -->';

export function packageNames(identity) {
  return [`Solar_${identity}_aarch64.dmg`, `Solar_${identity}_x64-setup.exe`,
    `Solar_${identity}_amd64.deb`, `Solar_${identity}_x86_64.AppImage`];
}

export function androidName(identity) {
  return `Solar_${identity}_android-arm64.apk`;
}

export function mobileNames(identity) {
  return [androidName(identity), `Solar_${identity}_ios-simulator.zip`];
}

export function updateNames(identity) {
  return [`Solar_Update_${identity}.json`, `Solar_Update_${identity}.sig`];
}

export function updateMarker(identity) {
  const [manifest, signature] = updateNames(identity);
  return `<!-- solar-update:v1 manifest=${manifest} signature=${signature} -->`;
}

export function completePackageInventory(current, identity, { allowLegacy = false, requireMobile = false } = {}) {
  const packages = packageNames(identity);
  const body = current?.body ?? '';
  const markerCount = body.split(PACKAGE_MARKER).length - 1;
  if (markerCount > 1) return false;
  const updates = body.split('<!-- solar-update:').length - 1;
  if (updates > 1) return false;
  const legacy = allowLegacy && updates === 0;
  if (!legacy && (updates !== 1 || !body.includes(updateMarker(identity)))) return false;
  const mobileMarkers = body.split('<!-- solar-mobile:').length - 1;
  const lines = body.split(/\r?\n/);
  const hasMobile = lines.includes(MOBILE_MARKER);
  const hasAndroid = lines.includes(ANDROID_MARKER);
  const betaIdentity = identity.startsWith('beta_');
  if (mobileMarkers !== Number(hasMobile) + Number(hasAndroid)
    || (hasMobile && hasAndroid)
    || (hasMobile && (legacy || markerCount !== 1 || !betaIdentity))
    || (hasAndroid && (legacy || markerCount !== 1 || betaIdentity))
    || (requireMobile && !hasMobile)) return false;
  const macOnly = legacy && markerCount === 0 && current?.assets?.length === 2;
  const names = new Set([...(macOnly ? packages.slice(0, 1) : packages),
    ...(!legacy ? [`Solar_${identity}_aarch64.app.tar.gz`, ...updateNames(identity)] : []),
    ...(hasMobile ? mobileNames(identity) : []),
    ...(hasAndroid ? [androidName(identity)] : []), 'SHA256SUMS']);
  return current?.assets?.length === names.size && current.assets.every((asset) =>
    names.delete(asset.name) && Number.isSafeInteger(asset.size) && asset.size > 0
    && asset.size <= (asset.name === 'SHA256SUMS' ? 4096 : 512 * 1024 * 1024))
    && names.size === 0;
}

export function betaNeedsBuild(eventName, current, tag, sha) {
  const previous = previousBeta(current);
  return !(eventName === 'push' && previous === sha && completePackageInventory(current, `beta_${sha}`, { requireMobile: true })
    && tag?.commit?.sha === sha && current.target_commitish === sha);
}

export function taggedReleaseNotes({ sha, version, git, server, repository, maxBytes = 96 * 1024 }) {
  // Stable tags survive the rolling release cleanup and must be in this
  // source's history. The currently published beta stays a cutover input only.
  const baseline = git('tag', '--merged', sha, '--list').split('\n')
    .filter(tag => NUMBERED_TAG.test(tag) && (!version || compareVersions(tag, version) < 0))
    .sort(compareVersions).at(-1);
  const range = baseline ? `${baseline}..${sha}` : sha;
  const heading = baseline ? `## Changes since Solar ${baseline}` : '## Source changes';
  const link = baseline
    ? `[Compare all changes](${server.origin}/${repository}/compare/${baseline}...${sha})`
    : `[View the full commit history](${server.origin}/${repository}/commits/${sha})`;
  const budget = maxBytes - Buffer.byteLength(`${heading}\n\n\n\n${link}`) - 150;
  const lines = [];
  let bytes = 0;
  let truncated = false;
  const pageSize = 256;
  for (let offset = 0; !truncated; offset += pageSize) {
    const commits = git('log', '--format=%h %s', `--max-count=${pageSize}`, `--skip=${offset}`, range, '--').split('\n').filter(Boolean);
    for (const line of commits) {
      const safe = line.replace(/[\x00-\x1f\x7f]/g, ' ').slice(0, 500)
        .replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
      const bullet = `- ${safe}`;
      bytes += Buffer.byteLength(bullet, 'utf8') + 1;
      if (bytes > budget) { truncated = true; break; }
      lines.push(bullet);
    }
    if (commits.length < pageSize) break;
  }
  const list = lines.length ? `\n\n${lines.join('\n')}` : truncated ? '' : '\n\nThere are no additional source changes.';
  const limit = truncated ? '\n\nThe full history is available in the link below.' : '';
  return `${heading}${list}${limit}\n\n${link}`;
}
