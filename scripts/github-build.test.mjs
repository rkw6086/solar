import assert from 'node:assert/strict';
import test from 'node:test';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { packageNames, mobileNames, updateNames, updateMarker, PACKAGE_MARKER, MOBILE_MARKER } from './ci/release-channels.mjs';
import { checkGitHubBuild, githubContext } from './ci/check-github-build.mjs';
const sha = 'a'.repeat(40);
const previous = 'b'.repeat(40);
const mainPush = {env:{GITHUB_EVENT_NAME:'push'},event:{ref:'refs/heads/main',after:sha,deleted:false}};
const base = { GITHUB_SERVER_URL:'https://github.com', GITHUB_REPOSITORY:'rkw6086/solar',
  GITHUB_EVENT_NAME:'workflow_dispatch', GITHUB_REF:'refs/heads/main', GITHUB_SHA:sha,
  GITHUB_TOKEN:'test-token', SOLAR_JOB_ID:'123-1' };
const beta = (commit=previous) => ({id:7,tag_name:'beta',prerelease:true,draft:false,target_commitish:commit,
  body:`<!-- solar-beta:v1 commit=${commit} -->\n${PACKAGE_MARKER}\n${updateMarker(`beta_${commit}`)}`,assets:[...[...packageNames(`beta_${commit}`),`Solar_beta_${commit}_aarch64.app.tar.gz`,...updateNames(`beta_${commit}`)].map(name=>({name,size:123})),{name:'SHA256SUMS',size:100}]});
function betaWithMobile(commit = previous) {
  const release = beta(commit);
  return { ...release,
    body: release.body + '\n' + MOBILE_MARKER,
    assets: [...release.assets, ...mobileNames(`beta_${commit}`).map(name => ({ name, size: 123 }))],
  };
}
async function fixture(run, { env: extra={}, current=null, head=sha, dirty=false, tags='0.1.0\n0.1.3', event={}, foreignTag=null, stages=[], remoteReleaseTag=sha }={}) {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(),'solar-github-test-'));
  const env = {...base, RUNNER_TEMP:directory, GITHUB_OUTPUT:path.join(directory,'output'),GITHUB_ENV:path.join(directory,'env'),...extra};
  const calls=[];
  const git = (...args) => {
    if(args[0]==='status')return dirty?' M file':'';
    if(args[0]==='rev-parse')return sha;
    if(args[0]==='merge-base')return '';
    if(args[0]==='tag')return tags;
    if(args[0]==='log')return 'aabbccd Improve Orbits';
    throw new Error('Unexpected git '+args.join(' '));
  };
  const api=async (url,missing)=>{
    calls.push(url);
    if(url.startsWith('/releases?'))return [...(current?[current]:[]), ...stages];
    if(url==='/releases/7')return current;
    if(url==='/branches/main')return {commit:{sha:head}};
    if(url==='/git/ref/tags/beta')return current||foreignTag?{ref:'refs/tags/beta',object:{type:'commit',sha:foreignTag??current.target_commitish}}:null;
    if(url.startsWith('/git/ref/tags/beta-stage-'))return {ref:'refs/'+decodeURIComponent(url.slice('/git/ref/'.length)),object:{type:'commit',sha}};
    if(url==='/git/ref/tags/0.1.3')return {ref:'refs/tags/0.1.3',object:{type:'commit',sha:remoteReleaseTag}};
    throw new Error('Unexpected API '+url);
  };
  try { await run({env,directory,event,git,api,versions:(_dir,expected)=>{
    if(expected && expected!=='0.1.3')throw new Error('Version mismatch');
    return '0.1.3';
  },notesForVersion:()=>'- Stable changes.'}, calls); }
  finally { fs.rmSync(directory,{recursive:true,force:true}); }
}
test('GitHub context is restricted to Solar and supported event refs',()=>{
  assert.equal(githubContext(base,{}),'beta');
  for(const env of [{...base,GITHUB_REPOSITORY:'stranger/solar'},{...base,GITHUB_SERVER_URL:'https://example.invalid'},
    {...base,GITHUB_API_URL:'https://evil.example'},{...base,GITHUB_REF:'refs/heads/topic'},
    {...base,GITHUB_EVENT_NAME:'push',GITHUB_REF:'refs/tags/beta'}]) assert.throws(()=>githubContext(env,{}));
});
test('stable signing requires a non-deleted exact version tag push',()=>{
  const env={...base,GITHUB_EVENT_NAME:'push',GITHUB_REF:'refs/tags/0.1.3'};
  assert.equal(githubContext(env,{after:sha}),'release');
  assert.throws(()=>githubContext(env,{deleted:true,after:sha}));
  assert.throws(()=>githubContext(env,{after:'0'.repeat(40)}));
  assert.throws(()=>githubContext({...env,GITHUB_REF:'refs/tags/v0.1.3'},{after:sha}));
  assert.throws(()=>githubContext({...env,GITHUB_EVENT_NAME:'workflow_dispatch'},{after:sha}));
});
test('only an exact live main push can prepare a push beta',async()=>{
  const env={...base,...mainPush.env};
  assert.equal(githubContext(env,mainPush.event),'beta');
  for (const bad of [{deleted:true},{deleted:undefined},{after:previous},{after:'0'.repeat(40)},{ref:'refs/heads/test'}])
    assert.throws(()=>githubContext(env,{...mainPush.event,...bad}));
  assert.throws(()=>githubContext({...base,GITHUB_EVENT_NAME:'schedule'},{}));
  await fixture(async opts=>assert.equal((await checkGitHubBuild(opts)).build,true),mainPush);
  await fixture(async opts=>assert.equal((await checkGitHubBuild(opts)).build,false),{...mainPush,head:previous});
  await fixture(async opts=>assert.rejects(checkGitHubBuild(opts),/triggering source/),{
    env:{...mainPush.env,GITHUB_SHA:previous},event:{...mainPush.event,after:previous}});
});
test('manual beta creates bounded notes and exact source outputs',async()=>fixture(async(options,calls)=>{
  const result=await checkGitHubBuild(options);
  assert.equal(result.channel,'beta');assert.equal(result.sha,sha);assert.equal(result.previous,previous);assert.equal(result.previousId,'7');
  assert.match(fs.readFileSync(options.env.GITHUB_OUTPUT,'utf8'),new RegExp(`beta_id=${sha}`));
  assert.match(fs.readFileSync(options.env.GITHUB_ENV,'utf8'),/SOLAR_PREVIOUS_BETA_RELEASE_ID=7/);
  const notes = fs.readFileSync(path.join(options.directory, 'solar-notes-123-1', 'release-notes.md'), 'utf8');
  assert.match(notes, /Changes since Solar 0\.1\.3/);
  assert.match(notes, /Improve Orbits/);
  assert.ok(!notes.includes(previous));
  assert.ok(calls.includes('/branches/main'));
},{current:beta(),tags:'0.1.0\n0.1.3\nbeta\nbeta-stage-old'}));
test('unchanged healthy push beta skips while manual rebuilds',async()=>{
  await fixture(async options=>assert.equal((await checkGitHubBuild(options)).build,false),{current:betaWithMobile(sha),...mainPush});
  await fixture(async options=>assert.equal((await checkGitHubBuild(options)).build,true),{current:betaWithMobile(sha)});
});
test('missing mobile beta attachment repairs an unchanged push source',async()=>{
  const current=betaWithMobile(sha);current.assets.pop();
  await fixture(async options=>assert.equal((await checkGitHubBuild(options)).build,true),{current,...mainPush});
});
test('same-source desktop-only beta is rebuilt with both mobile downloads',async()=>{
  const current=beta(sha);
  await fixture(async options=>assert.equal((await checkGitHubBuild(options)).build,true),{current,...mainPush});
});
test('same-source legacy macOS beta is rebuilt with all platform packages',async()=>{
  const current=beta(sha);
  current.body=current.body.replace(`\n${PACKAGE_MARKER}`, '').replace(`\n${updateMarker(`beta_${sha}`)}`, '');
  current.assets=[current.assets[0],current.assets.at(-1)];
  await fixture(async options=>assert.equal((await checkGitHubBuild(options)).build,true),{current,...mainPush});
});
test('dirty, stale and foreign beta states are rejected',async()=>{
  await fixture(async options=>assert.rejects(checkGitHubBuild(options),/clean/),{dirty:true});
  await fixture(async options=>assert.rejects(checkGitHubBuild(options),/current GitHub main/),{head:previous});
  await fixture(async options=>assert.rejects(checkGitHubBuild(options),/unowned beta/),{foreignTag:previous});
  const current=beta();current.body='Manual release';
  await fixture(async options=>assert.rejects(checkGitHubBuild(options),/existing beta/),{current});
});
test('fork pull requests validate without any token or release API access',async()=>fixture(async(options,calls)=>{
  assert.equal((await checkGitHubBuild(options)).channel,'ci');assert.deepEqual(calls,[]);
},{env:{GITHUB_EVENT_NAME:'pull_request',GITHUB_REF:'refs/pull/9/merge',GITHUB_TOKEN:''},event:{pull_request:{base:{ref:'main',repo:{full_name:'rkw6086/solar'}}}}}));
test('pull requests must target the trusted default branch',()=>{
  assert.throws(()=>githubContext({...base,GITHUB_EVENT_NAME:'pull_request'},{pull_request:{base:{ref:'topic',repo:{full_name:'rkw6086/solar'}}}}));
});
test('stable tags bind exact version and cannot publish below a newer tag',async()=>{
  await fixture(async options=>{
    assert.equal((await checkGitHubBuild(options)).channel,'release');
    const notes = fs.readFileSync(path.join(options.directory, 'solar-notes-123-1', 'release-notes.md'), 'utf8');
    assert.match(notes, /^- Stable changes\./);
    assert.match(notes, /Changes since Solar 0\.1\.0/);
    assert.match(notes, /Improve Orbits/);
  },{env:{GITHUB_EVENT_NAME:'push',GITHUB_REF:'refs/tags/0.1.3'}});
  await fixture(async options=>assert.rejects(checkGitHubBuild(options),/newer stable/),{env:{GITHUB_EVENT_NAME:'push',GITHUB_REF:'refs/tags/0.1.3'},tags:'0.1.3\n0.1.4'});
});
test('a remote version tag moved away from its triggering source is rejected',async()=>{
  await fixture(async options=>assert.rejects(checkGitHubBuild(options),/tag or source changed/),{
    env:{GITHUB_EVENT_NAME:'push',GITHUB_REF:'refs/tags/0.1.3'},remoteReleaseTag:previous,
  });
});
test('published stable is skipped only for an owned exact source',async()=>{
  const current={id:7,tag_name:'0.1.3',draft:false,prerelease:false,target_commitish:sha,body:`<!-- solar-release:v1 tag=0.1.3 commit=${sha} -->`};
  await fixture(async options=>assert.equal((await checkGitHubBuild(options)).build,false),{current,env:{GITHUB_EVENT_NAME:'push',GITHUB_REF:'refs/tags/0.1.3'}});
  current.body='Foreign';
  await fixture(async options=>assert.rejects(checkGitHubBuild(options),/does not match/),{current,env:{GITHUB_EVENT_NAME:'push',GITHUB_REF:'refs/tags/0.1.3'}});
});

test('owned staged beta recovers its orphan alias after interrupted cutover',async()=>{
  const stage={...beta(sha), id:10,tag_name:`beta-stage-${sha}-0123456789abcdef`,body:`${beta(sha).body}\n<!-- solar-beta-transition:v1 previous=${previous} release=7 -->`};
  await fixture(async options=>{const result=await checkGitHubBuild(options);assert.equal(result.previous,previous);assert.equal(result.previousId,'10');},{foreignTag:previous,stages:[stage]});
  stage.body=`<!-- solar-beta:v1 commit=${sha} -->`;
  await fixture(async options=>assert.rejects(checkGitHubBuild(options),/unowned beta/),{foreignTag:previous,stages:[stage]});
});

test('an interrupted mobile beta stage requires both marked downloads for recovery', async () => {
  const stagedBeta = betaWithMobile(sha);
  const stage = { ...stagedBeta, id: 10,
    tag_name: `beta-stage-${sha}-0123456789abcdef`,
    body: `${stagedBeta.body}\n<!-- solar-beta-transition:v1 previous=${previous} release=7 -->`,
  };
  await fixture(async options => assert.equal((await checkGitHubBuild(options)).previousId, '10'),
    { foreignTag: previous, stages: [stage] });
  stage.assets.pop();
  await fixture(async options => assert.rejects(checkGitHubBuild(options), /unowned beta/),
    { foreignTag: previous, stages: [stage] });
});

test('legacy orphan stage is recognized but incomplete current-platform stage is rejected',async()=>{
  const stage={...beta(sha),id:10,tag_name:`beta-stage-${sha}-0123456789abcdef`,
    body:`<!-- solar-beta:v1 commit=${sha} -->\n<!-- solar-beta-transition:v1 previous=${previous} release=7 -->`};
  stage.assets=[stage.assets[0],stage.assets.at(-1)];
  await fixture(async options=>assert.equal((await checkGitHubBuild(options)).previous,previous),{foreignTag:previous,stages:[stage]});
  stage.body+=`\n${PACKAGE_MARKER}`;
  await fixture(async options=>assert.rejects(checkGitHubBuild(options),/unowned beta/),{foreignTag:previous,stages:[stage]});
});

test('main has one beta package trigger and publication cannot be cancelled by a newer build', () => {
  const workflow = fs.readFileSync(new URL('../.github/workflows/build.yml', import.meta.url), 'utf8');
  const desktop = fs.readFileSync(new URL('../.github/workflows/desktop-builds.yml', import.meta.url), 'utf8');
  const triggers = workflow.slice(workflow.indexOf('\non:\n'), workflow.indexOf('\npermissions:\n'));
  assert.match(triggers, /\n  push:\n    branches: \[main\]/);
  assert.match(triggers, /\n  workflow_dispatch:/);
  assert.doesNotMatch(triggers, /\bschedule:/);
  assert.doesNotMatch(desktop, /^  push:/m, 'desktop packages build through the release workflow on push');
  const mobile = workflow.slice(workflow.indexOf('\n  mobile:\n'), workflow.indexOf('\n  packages:\n'));
  assert.match(mobile, /needs\.prepare\.outputs\.channel == 'beta' \|\| needs\.prepare\.outputs\.channel == 'release'/);
  assert.match(mobile, /channel: \$\{\{ needs\.prepare\.outputs\.channel \}\}/);
  assert.doesNotMatch(mobile, /github\.event_name == 'push'/, 'manual beta builds must also build mobile packages');
  assert.doesNotMatch(mobile, /channel == 'ci'/);
  const packages = workflow.slice(workflow.indexOf('\n  packages:\n'), workflow.indexOf('\n  publish:\n'));
  assert.match(packages, /cancel-in-progress:.*channel == 'beta'/);
  const publish = workflow.slice(workflow.indexOf('\n  publish:\n'));
  assert.match(publish, /group: solar-publication\n      queue: max\n      cancel-in-progress: false/);
  assert.match(publish, /needs: \[[^\]]*\bmobile\b/);
  assert.match(publish, /needs\.packages\.result == 'success'/);
  assert.match(publish, /needs\.mobile\.result == 'success'/);
  assert.doesNotMatch(publish, /channel != 'beta' \|\| needs\.mobile\.result/);
  assert.match(publish, /--name solar-relay-android-beta/);
  assert.match(publish, /--name solar-relay-android[^-]/);
  assert.match(publish, /--name solar-relay-ios-simulator/);
  const reusable = fs.readFileSync(new URL('../.github/workflows/mobile-builds.yml', import.meta.url), 'utf8');
  assert.match(reusable, /inputs\.channel == 'release'/);
  assert.match(reusable, /if: inputs\.channel != 'release'/);
  assert.match(reusable, /startsWith\(github\.ref, 'refs\/tags\/'\)/);
});
