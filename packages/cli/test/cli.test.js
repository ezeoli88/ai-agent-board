import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { arch, platform, tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import AdmZip from 'adm-zip';

import { startFakeGitHub } from './fake-github.js';
import './route-to-fake-github.js';
import * as download from '../bin/download.js';

const RELEASES = 'https://github.com/ezeoli88/ai-agent-board/releases';
const ASSET_HOST = 'https://release-assets.githubusercontent.com';

const CLI = fileURLToPath(new URL('../bin/cli.js', import.meta.url));
const PRELOAD = new URL('./route-to-fake-github.js', import.meta.url).href;
const { version: VERSION } = JSON.parse(
  readFileSync(new URL('../package.json', import.meta.url), 'utf-8')
);
const TAG = `v${VERSION}`;

const PLATFORM = {
  'linux-x64': 'linux-x64',
  'darwin-x64': 'macos-x64',
  'darwin-arm64': 'macos-arm64',
  'win32-x64': 'win-x64',
}[`${platform()}-${arch()}`];
const BINARY = platform() === 'win32' ? 'agent-board.exe' : 'agent-board';

// ── Helpers ────────────────────────────────────────────────────────

async function fakeGitHub(t, content) {
  const server = await startFakeGitHub(content);
  t.after(() => server.close());
  process.env.FAKE_GITHUB_PORT = String(server.port);
  return server;
}

function tempDir(t) {
  const dir = mkdtempSync(join(tmpdir(), 'agent-board-cli-test-'));
  // Windows can hold the .exe for a moment after it exits
  t.after(() => rmSync(dir, { recursive: true, force: true, maxRetries: 20, retryDelay: 100 }));
  return dir;
}

const sha256 = (data) => createHash('sha256').update(data).digest('hex');

const manifestFor = (entry) =>
  JSON.stringify({ version: VERSION, platforms: { [PLATFORM]: entry } });

/** A platform ZIP shaped like the released ones. */
function platformZip(binary) {
  const zip = new AdmZip();
  zip.addFile(BINARY, binary).header.method = 0; // stored: deflating node.exe is slow
  zip.addFile('public/index.html', Buffer.from('<h1>dashboard</h1>'));
  return zip.toBuffer();
}

/** Harmless program to ship as the "binary": it behaves like node itself. */
function nodeStandIn() {
  return platform() === 'win32'
    ? readFileSync(process.execPath)
    : Buffer.from(`#!/bin/sh\nexec "${process.execPath}" "$@"\n`);
}

/**
 * Runs the real bin/cli.js. The cache always goes to `cacheHome`: the default one
 * may hold a real agent-board binary, which must never start from a test.
 */
async function runCli(cacheHome, args = []) {
  const child = spawn(process.execPath, ['--import', PRELOAD, CLI, ...args], {
    env: { ...process.env, XDG_CACHE_HOME: cacheHome },
  });

  let output = '';
  const onData = (chunk) => {
    output += chunk;
    // The stand-in binary runs until its stdin closes
    if (output.includes('Update available')) child.stdin.end();
  };
  child.stdout.setEncoding('utf-8').on('data', onData);
  child.stderr.setEncoding('utf-8').on('data', onData);

  const code = await new Promise((resolve, reject) => {
    child.on('error', reject);
    child.on('close', resolve);
  });
  return { code, output };
}

// ── URLs ───────────────────────────────────────────────────────────

test('asset URLs point to the GitHub release of the given version', () => {
  assert.equal(
    download.releaseAssetUrl('1.2.3', 'agent-board-linux-x64.zip'),
    'https://github.com/ezeoli88/ai-agent-board/releases/download/v1.2.3/agent-board-linux-x64.zip'
  );
  assert.equal(
    download.LATEST_MANIFEST_URL,
    'https://github.com/ezeoli88/ai-agent-board/releases/latest/download/manifest.json'
  );
});

// ── HTTP ───────────────────────────────────────────────────────────

test('fetchJSON follows the redirects of a latest-release asset to another host', async (t) => {
  const github = await fakeGitHub(t, {
    latest: 'v2.0.0',
    releases: { 'v2.0.0': { 'manifest.json': '{"version":"2.0.0"}' } },
  });

  const manifest = await download.fetchJSON(`${RELEASES}/latest/download/manifest.json`);

  assert.deepEqual(manifest, { version: '2.0.0' });
  assert.deepEqual(github.requests, [
    `${RELEASES}/latest/download/manifest.json`,
    `${RELEASES}/download/v2.0.0/manifest.json`,
    `${ASSET_HOST}/v2.0.0/manifest.json?sig=test`,
  ]);
});

test('downloadFile follows a redirect to another host and writes the exact bytes', async (t) => {
  const body = Buffer.from([0x50, 0x4b, 0x00, 0xff, 0x0d, 0x0a, 0x80]);
  await fakeGitHub(t, { releases: { 'v2.0.0': { 'app.zip': body } } });
  const dest = join(tempDir(t), 'app.zip');
  const progress = [];

  await download.downloadFile(`${RELEASES}/download/v2.0.0/app.zip`, dest, (done, total) =>
    progress.push([done, total])
  );

  assert.deepEqual(readFileSync(dest), body);
  assert.deepEqual(progress.at(-1), [7, 7]);
});

test('fetchJSON and downloadFile reject when the asset does not exist', async (t) => {
  await fakeGitHub(t, { releases: {} });
  const dest = join(tempDir(t), 'app.zip');
  const url = `${RELEASES}/download/v2.0.0/app.zip`;

  await assert.rejects(download.fetchJSON(url), /HTTP 404/);
  await assert.rejects(download.downloadFile(url, dest), /HTTP 404/);
  assert.equal(existsSync(dest), false);
});

// ── The CLI, end to end ────────────────────────────────────────────

test('a first run installs the binary from the GitHub release and starts it', async (t) => {
  const zip = platformZip(nodeStandIn());
  const asset = `agent-board-${PLATFORM}.zip`;
  const github = await fakeGitHub(t, {
    latest: 'v99.0.0',
    releases: {
      [TAG]: { 'manifest.json': manifestFor({ zip: asset, sha256: sha256(zip) }), [asset]: zip },
      'v99.0.0': { 'manifest.json': '{"version":"99.0.0"}' },
    },
  });
  const cacheHome = tempDir(t);

  // Says that it started, then waits for stdin to close (or gives up)
  const script = `
    console.log('started with ' + process.argv.slice(1).join(' '));
    process.stdin.resume().on('end', () => process.exit(7));
    setTimeout(() => process.exit(1), 20000);
  `;
  const { code, output } = await runCli(cacheHome, ['-e', script, '--', '--port', '1234']);

  assert.match(output, /Verifying checksum\.\.\. OK/);
  assert.match(output, /started with --port 1234/);
  assert.match(output, new RegExp(`Update available: ${TAG} -> v99\\.0\\.0`));
  assert.equal(code, 7, output);

  assert.deepEqual(
    github.requests.filter((url) => url.startsWith('https://github.com/')),
    [
      `${RELEASES}/download/${TAG}/manifest.json`,
      `${RELEASES}/download/${TAG}/agent-board-${PLATFORM}.zip`,
      `${RELEASES}/latest/download/manifest.json`,
      `${RELEASES}/download/v99.0.0/manifest.json`,
    ]
  );

  const installDir = join(cacheHome, 'agent-board', TAG, PLATFORM);
  assert.equal(existsSync(join(installDir, BINARY)), true);
  assert.equal(readFileSync(join(installDir, 'public', 'index.html'), 'utf-8'), '<h1>dashboard</h1>');
  assert.equal(existsSync(join(installDir, 'agent-board.zip')), false);
});

test('a ZIP that does not match its checksum is deleted, not installed', async (t) => {
  const github = await fakeGitHub(t, {
    releases: {
      [TAG]: {
        // Not the usual name: only the manifest says what to download
        'manifest.json': manifestFor({ zip: 'renamed.zip', sha256: sha256('something else') }),
        'renamed.zip': platformZip(Buffer.from('not a program')),
      },
    },
  });
  const cacheHome = tempDir(t);

  const { code, output } = await runCli(cacheHome);

  assert.match(output, /SHA-256 mismatch/);
  assert.equal(code, 1);
  assert.ok(github.requests.includes(`${RELEASES}/download/${TAG}/renamed.zip`));

  const installDir = join(cacheHome, 'agent-board', TAG, PLATFORM);
  assert.equal(existsSync(join(installDir, 'agent-board.zip')), false);
  assert.equal(existsSync(join(installDir, BINARY)), false);
});

for (const [missing, entry] of [
  ['checksum', { zip: 'app.zip' }],
  ['ZIP name', { sha256: sha256('app') }],
]) {
  test(`a manifest entry without a ${missing} stops the install before any download`, async (t) => {
    const github = await fakeGitHub(t, {
      releases: { [TAG]: { 'manifest.json': manifestFor(entry), 'app.zip': 'app' } },
    });

    const { code, output } = await runCli(tempDir(t));

    assert.match(output, new RegExp(`No ZIP with a checksum found for platform "${PLATFORM}" in manifest`));
    assert.equal(code, 1);
    assert.equal(github.requests.filter((url) => !url.includes('manifest.json')).length, 0);
  });
}
