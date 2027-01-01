#!/usr/bin/env node
/**
 * Test suite for npm package structure
 *
 * This tests the npm package structure, wrapper script, and postinstall logic.
 * Run with: node scripts/ci/test-npm-packages.mjs
 */
import fs from 'fs';
import os from 'os';
import path from 'path';
import { spawnSync } from 'child_process';
import { createRequire } from 'module';
import { fileURLToPath } from 'url';
import assert from 'assert';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const ROOT = path.join(__dirname, '..', '..');

// Colors for output
const GREEN = '\x1b[32m';
const RED = '\x1b[31m';
const RESET = '\x1b[0m';

let testsPassed = 0;
let testsFailed = 0;

function test(name, fn) {
  try {
    fn();
    testsPassed++;
    console.log(`${GREEN}✓${RESET} ${name}`);
  } catch (error) {
    testsFailed++;
    console.log(`${RED}✗${RESET} ${name}`);
    console.log(`  ${error.message}`);
  }
}

console.log('\n🧪 npm Package Structure Test Suite\n');

// Test 1: Main package.json exists and is valid
test('Main package.json exists and has correct structure', () => {
  const pkgPath = path.join(ROOT, 'npm', 'rskim', 'package.json');
  assert.ok(fs.existsSync(pkgPath), 'Main package.json should exist');

  const pkg = JSON.parse(fs.readFileSync(pkgPath, 'utf8'));
  assert.strictEqual(pkg.name, 'rskim', 'Package name should be rskim');
  assert.ok(pkg.bin.skim, 'Should have skim binary');
  assert.ok(pkg.bin.rskim, 'Should have rskim binary alias');
  assert.ok(pkg.optionalDependencies, 'Should have optionalDependencies');
  assert.ok(pkg.scripts.postinstall, 'Should have postinstall script');
});

// Test 2: Wrapper script exists
test('Wrapper script exists and is valid Node.js', () => {
  const wrapperPath = path.join(ROOT, 'npm', 'rskim', 'bin', 'skim');
  assert.ok(fs.existsSync(wrapperPath), 'Wrapper script should exist');

  const content = fs.readFileSync(wrapperPath, 'utf8');
  assert.ok(content.startsWith('#!/usr/bin/env node'), 'Should have node shebang');
  assert.ok(content.includes('isMusl'), 'Should have musl detection');
  assert.ok(content.includes('getPlatformPackage'), 'Should have platform package resolution');
  assert.ok(content.includes('spawnSync'), 'Should use spawnSync for execution');
});

// Test 3: Postinstall script exists
test('Postinstall script exists', () => {
  const postinstallPath = path.join(ROOT, 'npm', 'rskim', 'scripts', 'postinstall.js');
  assert.ok(fs.existsSync(postinstallPath), 'Postinstall script should exist');

  const content = fs.readFileSync(postinstallPath, 'utf8');
  assert.ok(content.includes('isMusl'), 'Should have musl detection');
  assert.ok(content.includes('downloadToFile'), 'Should have download fallback');
});

// Test 4: All platform packages exist
const PLATFORM_PACKAGES = [
  'cli-darwin-arm64',
  'cli-darwin-x64',
  'cli-linux-arm64',
  'cli-linux-x64',
  'cli-linux-arm64-musl',
  'cli-linux-x64-musl',
  'cli-win32-x64',
];

for (const pkg of PLATFORM_PACKAGES) {
  test(`Platform package ${pkg} exists with valid package.json`, () => {
    const pkgPath = path.join(ROOT, 'npm', pkg, 'package.json');
    assert.ok(fs.existsSync(pkgPath), `${pkg}/package.json should exist`);

    const pkgJson = JSON.parse(fs.readFileSync(pkgPath, 'utf8'));
    assert.strictEqual(pkgJson.name, `@rskim/${pkg}`, `Package name should be @rskim/${pkg}`);
    assert.ok(pkgJson.os, 'Should specify os');
    assert.ok(pkgJson.cpu, 'Should specify cpu');
    assert.ok(pkgJson.files, 'Should specify files');

    // musl packages should have libc field
    if (pkg.includes('musl')) {
      assert.ok(pkgJson.libc, 'musl packages should specify libc');
      assert.ok(pkgJson.libc.includes('musl'), 'musl packages should specify musl libc');
    }
  });
}

// Test 5: Optional dependencies in main package match platform packages
test('Main package optional dependencies match platform packages', () => {
  const mainPkg = JSON.parse(fs.readFileSync(path.join(ROOT, 'npm', 'rskim', 'package.json'), 'utf8'));
  const optDeps = Object.keys(mainPkg.optionalDependencies);

  for (const pkg of PLATFORM_PACKAGES) {
    const fullName = `@rskim/${pkg}`;
    assert.ok(optDeps.includes(fullName), `Should have ${fullName} as optional dependency`);
  }

  assert.strictEqual(optDeps.length, PLATFORM_PACKAGES.length, 'Should have exactly the right number of optional deps');
});

// Test 6: Generate script exists
test('Generate npm packages script exists', () => {
  const scriptPath = path.join(ROOT, 'scripts', 'generate-npm-packages.mjs');
  assert.ok(fs.existsSync(scriptPath), 'Generate script should exist');

  const content = fs.readFileSync(scriptPath, 'utf8');
  assert.ok(content.includes('PLATFORM_PACKAGES'), 'Should define PLATFORM_PACKAGES');
  assert.ok(content.includes('updatePackageVersion'), 'Should have version update function');
  assert.ok(content.includes('copyBinary'), 'Should have binary copy function');
});

// Test 7: Musl detection logic validation
test('Musl detection checks multiple sources', () => {
  const wrapperContent = fs.readFileSync(path.join(ROOT, 'npm', 'rskim', 'bin', 'skim'), 'utf8');

  // Check for all three detection methods
  assert.ok(wrapperContent.includes('/etc/os-release'), 'Should check /etc/os-release');
  assert.ok(wrapperContent.includes('ldd --version'), 'Should check ldd output');
  assert.ok(wrapperContent.includes('ld-musl'), 'Should check for musl linker');
});

// Test 8: Error messages are user-friendly
test('Wrapper has helpful error messages', () => {
  const wrapperContent = fs.readFileSync(path.join(ROOT, 'npm', 'rskim', 'bin', 'skim'), 'utf8');

  assert.ok(wrapperContent.includes('cargo install rskim'), 'Should suggest cargo install');
  assert.ok(wrapperContent.includes('https://github.com/dean0x/skim/issues'), 'Should link to issues');
  assert.ok(wrapperContent.includes('Supported platforms'), 'Should list supported platforms');
});

const MAIN_PACKAGE = path.join(ROOT, 'npm', 'rskim');
const BINARY_NAME = process.platform === 'win32' ? 'skim.exe' : 'skim';
const FIXTURE_VERSION = '8.9.10-fixture';
const TIMEOUT = 10_000;
const require = createRequire(import.meta.url);

function findFixtureProcesses(dir) {
  let result;
  if (process.platform === 'win32') {
    const script = 'Get-CimInstance Win32_Process -ErrorAction Stop | Where-Object { ' +
      '$_.CommandLine -and $_.CommandLine.Contains($env:RSKIM_TEST_DIR) } | Select-Object -ExpandProperty ProcessId';
    result = spawnSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', script], {
      env: { ...process.env, RSKIM_TEST_DIR: dir },
      encoding: 'utf8',
      timeout: TIMEOUT,
    });
    assert.ifError(result.error);
    assert.strictEqual(result.status, 0, result.stderr);
  } else {
    const pattern = dir.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
    result = spawnSync('pgrep', ['-f', '--', pattern], { encoding: 'utf8', timeout: TIMEOUT });
    assert.ifError(result.error);
    assert.ok(result.status === 0 || result.status === 1, `pgrep failed: ${result.stderr}`);
  }
  const pids = (result.stdout.match(/\S+/g) || []).map(Number);
  assert.ok(pids.every(pid => Number.isSafeInteger(pid) && pid > 1 && pid !== process.pid), 'Invalid fixture process ID');
  return pids;
}

function stopFixtureProcesses(dir) {
  const pids = findFixtureProcesses(dir);
  if (pids.length === 0) return [];
  for (const pid of pids) {
    try {
      process.kill(pid, 'SIGKILL');
    } catch (error) {
      if (error.code !== 'ESRCH') throw error;
    }
  }
  for (let attempt = 0; attempt < 10; attempt++) {
    if (findFixtureProcesses(dir).length === 0) return pids;
  }
  throw new Error(`Fixture processes remain after stop (PIDs: ${pids.join(', ')})`);
}

function withPackageFixture(fn) {
  const dir = fs.mkdtempSync(path.join(fs.realpathSync(os.tmpdir()), 'rskim-npm-test-'));
  let failure;
  function recordFailure(error) {
    if (failure) failure.message += `\n  ${error.message}`;
    else failure = error;
  }

  try {
    for (const dirName of ['bin', 'native', 'scripts']) {
      fs.mkdirSync(path.join(dir, dirName));
    }
    for (const file of ['bin/skim', 'scripts/postinstall.js']) {
      fs.copyFileSync(path.join(MAIN_PACKAGE, file), path.join(dir, file));
    }
    const pkg = require(path.join(MAIN_PACKAGE, 'package.json'));
    fs.writeFileSync(path.join(dir, 'package.json'), JSON.stringify({ ...pkg, version: FIXTURE_VERSION }));
    const launcher = path.join(dir, 'bin', 'skim');
    // Run the copy through Node. The OS must refuse a direct start of this file.
    fs.chmodSync(launcher, 0o644);
    fn({ dir, launcher, native: path.join(dir, 'native', BINARY_NAME) });
  } catch (error) {
    recordFailure(error);
  }
  try {
    const pids = stopFixtureProcesses(dir);
    if (pids.length > 0) {
      recordFailure(new Error(`Fixture processes did not exit (PIDs: ${pids.join(', ')})`));
    }
    fs.rmSync(dir, { recursive: true, force: true });
  } catch (error) {
    recordFailure(error);
  }
  if (failure) throw failure;
}

function runLauncher({ dir, launcher }, args = [], extraEnv = {}) {
  const env = { ...process.env };
  delete env.SKIM_NPM_LAUNCHER_PID;
  delete env.SKIM_NPM_LAUNCHER_DEPTH;
  delete env.NODE_OPTIONS;
  const result = spawnSync(process.execPath, [launcher, ...args], {
    cwd: dir,
    env: { ...env, ...extraEnv },
    encoding: 'utf8',
    timeout: TIMEOUT,
  });
  assert.ifError(result.error);
  assert.strictEqual(result.signal, null);
  return result;
}

function assertMissingPackage(result, version = FIXTURE_VERSION) {
  const platform = `${process.platform}-${process.arch}`;
  const packageNames = PLATFORM_PACKAGES.filter(pkg => pkg === `cli-${platform}` || pkg === `cli-${platform}-musl`);
  const lines = result.stderr.split(/\r?\n/);
  assert.strictEqual(result.status, 1);
  assert.strictEqual(result.stdout, '');
  assert.strictEqual(lines.length, 4, result.stderr);
  assert.ok(packageNames.some(pkg => lines[0] === `skim: the platform package @rskim/${pkg}@${version} is not installed.`), lines[0]);
  assert.strictEqual(lines[1], 'npm can skip it when the registry does not have it yet (a few minutes after a release) or with --omit=optional.');
  assert.strictEqual(lines[2], `Fix: npm install -g rskim@${version} again, or cargo install rskim.`);
  assert.strictEqual(lines[3], '');
}

function writeStub(native, body, mode = 0o755) {
  fs.writeFileSync(native, `#!/bin/sh\n${body}\n`, { mode });
}

test('Launcher reports an unknown version when package metadata is missing or invalid', () => withPackageFixture(fixture => {
  const packageJson = path.join(fixture.dir, 'package.json');
  fs.unlinkSync(packageJson);
  assertMissingPackage(runLauncher(fixture), '<unknown>');
  fs.writeFileSync(packageJson, '{"version":"1.0.0 extra"}');
  assertMissingPackage(runLauncher(fixture), '<unknown>');
}));

test('Launcher names the missing platform package and version', () => withPackageFixture(fixture => {
  assertMissingPackage(runLauncher(fixture, ['--version']));
}));

for (const [name, env, message] of [
  ['Launcher refuses a direct launcher child', { SKIM_NPM_LAUNCHER_PID: String(process.pid) }, 'skim: the npm launcher cannot start itself.'],
  ['Launcher refuses depth 32', { SKIM_NPM_LAUNCHER_DEPTH: '32' }, 'skim: the npm launcher reached its depth limit of 32.'],
]) {
  test(name, () => withPackageFixture(fixture => {
    if (process.platform !== 'win32') writeStub(fixture.native, 'echo child; exit 0');
    const result = runLauncher(fixture, [], env);
    assert.strictEqual(result.stdout, '');
    assert.strictEqual(result.status, 1);
    assert.strictEqual(result.stderr.trimEnd(), message);
  }));
}

test('Launcher refuses malformed depths and treats an empty depth as unset', () => withPackageFixture(fixture => {
  for (const depth of ['abc', '-1', '1.5']) {
    const result = runLauncher(fixture, [], { SKIM_NPM_LAUNCHER_DEPTH: depth });
    assert.strictEqual(result.status, 1, depth);
    assert.strictEqual(result.stdout, '', depth);
    assert.strictEqual(result.stderr, 'skim: the npm launcher reached its depth limit of 32.\n', depth);
  }
  assertMissingPackage(runLauncher(fixture, [], { SKIM_NPM_LAUNCHER_DEPTH: '' }));
}));

if (process.platform === 'win32') {
  console.log('Skip Unix fallback link, shell stub, and signal tests on Windows.');
} else {
  test('Launcher treats a link to itself as a missing binary', () => withPackageFixture(fixture => {
    fs.symlinkSync(fixture.launcher, fixture.native);
    assertMissingPackage(runLauncher(fixture));
  }));

  test('Launcher treats a hard link to itself as a missing binary', () => withPackageFixture(fixture => {
    fs.linkSync(fixture.launcher, fixture.native);
    assertMissingPackage(runLauncher(fixture));
  }));

  test('Launcher runs the native fallback once and keeps its exit code', () => withPackageFixture(fixture => {
    writeStub(fixture.native, [
      'echo call >> calls',
      'test "$SKIM_NPM_LAUNCHER_PID" = "$PPID" || exit 91',
      'test "$SKIM_NPM_LAUNCHER_DEPTH" = 32 || exit 92',
      'test "$1" = --version || exit 93',
      'echo "skim 0.0.0"',
      'exit 3',
    ].join('\n'));
    const result = runLauncher(fixture, ['--version'], {
      SKIM_NPM_LAUNCHER_PID: String(process.pid + 1),
      SKIM_NPM_LAUNCHER_DEPTH: '31',
    });
    assert.strictEqual(result.stdout, 'skim 0.0.0\n');
    assert.strictEqual(result.stderr, '');
    assert.strictEqual(result.status, 3);
    assert.strictEqual(fs.readFileSync(path.join(fixture.dir, 'calls'), 'utf8'), 'call\n');
  }));

  test('Launcher returns exit 143 when the binary gets SIGTERM', () => withPackageFixture(fixture => {
    writeStub(fixture.native, 'kill -TERM $$');
    const result = runLauncher(fixture);
    assert.strictEqual(result.status, 143);
  }));
}

function runPostinstall({ dir }, mode, script = 'scripts/postinstall.js') {
  const mock = path.join(__dirname, 'fixtures', 'npm-registry.cjs');
  const result = spawnSync(process.execPath, ['--require', mock, script], {
    env: { ...process.env, NODE_OPTIONS: '', RSKIM_TEST_REGISTRY: mode, TMPDIR: dir, TEMP: dir, TMP: dir },
    cwd: dir, encoding: 'utf8', timeout: TIMEOUT,
  });
  assert.ifError(result.error);
  assert.strictEqual(result.status, 0, result.stderr);
  return result;
}

test('Postinstall import reports fallback presence and makes no request', () => withPackageFixture(fixture => {
  fs.writeFileSync(path.join(fixture.dir, 'import.cjs'), [
    "const { fallbackPath, isFallbackInstalled } = require('./scripts/postinstall.js');",
    "const assert = require('assert');",
    `assert.strictEqual(fallbackPath(), ${JSON.stringify(fixture.native)});`,
    'assert.strictEqual(isFallbackInstalled(), false);',
    "require('fs').writeFileSync(fallbackPath(), 'stub');",
    'assert.strictEqual(isFallbackInstalled(), true);',
  ].join('\n'));
  const result = runPostinstall(fixture, 'missing', 'import.cjs');
  assert.strictEqual(result.stdout + result.stderr, '');
  assert.ok(!fs.existsSync(path.join(fixture.dir, 'requests')));
}));

test('Postinstall explains each skipped download without a registry request', () => withPackageFixture(fixture => {
  fs.writeFileSync(fixture.native, 'stub');
  assert.strictEqual(runPostinstall(fixture, 'unsupported').stdout.trim(),
    'rskim: Skip download: the platform is not supported.');
  assert.strictEqual(runPostinstall(fixture, 'missing').stdout.trim(),
    'rskim: Skip download: the native fallback is present.');
  const stem = `cli-${process.platform}-${process.arch}`;
  const names = PLATFORM_PACKAGES.filter(name => name === stem || name === `${stem}-musl`);
  for (const name of names) {
    const dir = path.join(fixture.dir, 'node_modules', '@rskim', name);
    fs.mkdirSync(dir, { recursive: true });
    fs.writeFileSync(path.join(dir, BINARY_NAME), 'stub');
  }
  const output = runPostinstall(fixture, 'missing').stdout.trim();
  assert.ok(names.some(name => output === `rskim: Skip download: @rskim/${name} is present.`), output);
  assert.ok(!fs.existsSync(path.join(fixture.dir, 'requests')));
}));

test('Postinstall reports HTTP 404 and leaves no binary', () => withPackageFixture(fixture => {
  const result = runPostinstall(fixture, 'missing');
  assert.match(result.stdout, /^rskim: Downloading @rskim\//);
  assert.ok(result.stdout.trimEnd().endsWith(`@${FIXTURE_VERSION}...`), result.stdout);
  assert.match(result.stderr, /^rskim: Failed to download binary:.*HTTP 404/m);
  const urls = fs.readFileSync(path.join(fixture.dir, 'requests'), 'utf8').trim().split('\n');
  assert.strictEqual(urls.length, 1);
  assert.strictEqual(new URL(urls[0]).hostname, 'registry.npmjs.org');
  assert.ok(!fs.existsSync(fixture.native));
  assert.ok(!fs.readdirSync(fixture.dir).some(name => name.startsWith('rskim-')));
}));

const ARCHIVE_BINARY = Buffer.from('fixture binary\n');

function buildArchive({ dir }) {
  const archiveDir = path.join(dir, 'package');
  fs.mkdirSync(archiveDir);
  fs.writeFileSync(path.join(archiveDir, BINARY_NAME), ARCHIVE_BINARY, { mode: 0o644 });
  const tar = spawnSync('tar', ['-czf', 'fixture.tgz', `package/${BINARY_NAME}`], {
    cwd: dir, encoding: 'utf8', timeout: TIMEOUT,
  });
  assert.ifError(tar.error);
  assert.strictEqual(tar.status, 0, tar.stderr);
}

test('Postinstall writes the downloaded binary to the native path', () => withPackageFixture(fixture => {
  buildArchive(fixture);
  const launcherBytes = fs.readFileSync(fixture.launcher);
  const result = runPostinstall(fixture, 'archive');
  assert.match(result.stdout, /^rskim: Binary downloaded successfully$/m);
  assert.ok(fs.existsSync(fixture.native), 'Expected a binary at the native path');
  assert.deepStrictEqual(fs.readFileSync(fixture.native), ARCHIVE_BINARY);
  assert.deepStrictEqual(fs.readFileSync(fixture.launcher), launcherBytes);
  if (process.platform !== 'win32') fs.accessSync(fixture.native, fs.constants.X_OK);
}));

for (const [name, mode, reason] of [
  ['Postinstall refuses an integrity mismatch', 'integrity-mismatch', 'Tarball integrity does not match'],
  ['Postinstall refuses missing integrity', 'missing-integrity', 'Tarball integrity is missing'],
  ['Postinstall refuses integrity without SHA-512', 'no-sha512', 'Tarball integrity has no SHA-512 digest'],
  ['Postinstall refuses an HTTP redirect', 'http-redirect', 'Redirect URL must use HTTPS and an allowed host'],
]) {
  test(name, () => withPackageFixture(fixture => {
    buildArchive(fixture);
    const result = runPostinstall(fixture, mode);
    assert.strictEqual(result.stderr, [
      `rskim: Failed to download binary: ${reason}`,
      'rskim: You may need to install via: cargo install rskim',
      '',
    ].join('\n'));
    assert.ok(!fs.existsSync(fixture.native), 'No binary must remain at the native path');
    assert.ok(!fs.readdirSync(fixture.dir).some(name => name.startsWith('rskim-')), 'No install temp folder must remain');
  }));
}

if (process.platform !== 'win32') {
  test('Launcher reports when the native fallback cannot execute', () => withPackageFixture(fixture => {
    writeStub(fixture.native, 'exit 0', 0o644);
    const result = runLauncher(fixture);
    assert.strictEqual(result.status, 1);
    assert.strictEqual(result.stdout, '');
    assert.match(result.stderr, /^ERROR: Binary exists but cannot be executed\./);
    assert.ok(result.stderr.includes(`Path: ${fixture.native}`), result.stderr);
    assert.match(result.stderr, /^Error: .*EACCES/m);
    assert.match(result.stderr, /^Workaround: Install via Cargo:$/m);
    assert.doesNotMatch(result.stderr, /C library/);
  }));

  test('Launcher gives the C library hint when the spawn returns ENOENT', () => withPackageFixture(fixture => {
    fs.writeFileSync(fixture.native, '#!/nonexistent/interpreter\n', { mode: 0o755 });
    const result = runLauncher(fixture);
    assert.strictEqual(result.status, 1);
    assert.match(result.stderr, /^Error: .*ENOENT/m);
    assert.match(result.stderr, /^This appears to be a C library compatibility issue\.$/m);
  }));
}

const release = fs.readFileSync(path.join(ROOT, '.github', 'workflows', 'release.yml'), 'utf8');
const configuredPackages = /^  NPM_PLATFORM_PACKAGES: (.+)$/m.exec(release)?.[1];
test('The release checks the same platform packages that rskim needs', () => {
  assert.deepStrictEqual(configuredPackages?.split(/\s+/).sort(), [...PLATFORM_PACKAGES].sort());
});

function waitFixture(dir, lastUrl) {
  // MOCK: All but the last package are ready on each check.
  writeStub(path.join(dir, 'curl'), [
    'for url do :; done',
    'printf "%s\\n" "$url" >> queries',
    'if [ "$url" = "$LAST_URL" ]; then',
    '  case "$MODE" in',
    '    lag) if [ ! -f seen ]; then touch seen; printf 404; exit 0; fi ;;',
    '    absent) printf 404; exit 0 ;;',
    '    error) printf 200; exit 1 ;;',
    '  esac',
    'fi',
    'printf 200',
  ].join('\n'));
  return (packages, mode, checks = '1', interval = '0', version = FIXTURE_VERSION, ...main) => {
    fs.writeFileSync(path.join(dir, 'queries'), '');
    const result = spawnSync('bash', [path.join(__dirname, 'wait-npm-platform-packages.sh'), version, checks, interval, ...main], {
      cwd: dir, encoding: 'utf8', timeout: TIMEOUT,
      env: { ...process.env, PATH: `${dir}:${process.env.PATH}`, NPM_PLATFORM_PACKAGES: packages, LAST_URL: lastUrl, MODE: mode },
    });
    assert.ifError(result.error);
    const queries = fs.readFileSync(path.join(dir, 'queries'), 'utf8').trim();
    return { ...result, urls: queries ? queries.split('\n') : [] };
  };
}

if (process.platform !== 'win32') {
  test('The release waits for the last package and stops after the final check', () => withPackageFixture(({ dir }) => {
    const packages = configuredPackages.split(' ');
    const last = packages[packages.length - 1];
    const urls = packages.map(pkg => `https://registry.npmjs.org/@rskim%2f${pkg}/${FIXTURE_VERSION}`);
    const runWait = waitFixture(dir, urls[urls.length - 1]);
    const ready = runWait(configuredPackages, 'ready', '2');
    assert.strictEqual(ready.status, 0, ready.stderr);
    assert.deepStrictEqual(ready.urls, urls);
    const lag = runWait(configuredPackages, 'lag', '3');
    assert.strictEqual(lag.status, 0, lag.stderr);
    assert.deepStrictEqual(lag.urls, [...urls, ...urls]);
    for (const mode of ['absent', 'error']) {
      const failed = runWait(configuredPackages, mode);
      assert.strictEqual(failed.status, 1);
      assert.deepStrictEqual(failed.urls, urls);
      assert.ok(failed.stderr.includes(`@rskim/${last}@${FIXTURE_VERSION}`), failed.stderr);
      assert.match(failed.stderr, /Run the failed job again later/);
      assert.match(failed.stderr, /release a new version/);
    }
    const main = runWait(configuredPackages, 'ready', '120', '0', FIXTURE_VERSION, 'rskim');
    assert.strictEqual(main.status, 0, main.stderr);
    assert.deepStrictEqual(main.urls, [`https://registry.npmjs.org/rskim/${FIXTURE_VERSION}`]);
    for (const args of [[last], [Array(7).fill(last).join(' ')], [configuredPackages, '121'],
      [configuredPackages, '1', '31'], [configuredPackages, '1', '0', 'unknown'],
      [configuredPackages, '1', '0', FIXTURE_VERSION, 'other']]) {
      const [list, ...bounds] = args;
      const invalid = runWait(list, 'ready', ...bounds);
      assert.strictEqual(invalid.status, 1);
      assert.deepStrictEqual(invalid.urls, []);
    }
  }));

  const platform = configuredPackages.split(' ');

  // Run the npm steps of release.yml in order, as the release job does.
  const npmSteps = release.slice(release.indexOf('- name: Publish platform packages'), release.indexOf('\n  trigger-homebrew:'))
    .split(/^ {6}- name: /m)
    .map(step => /^ {8}run: (?:\|\n((?: {10}.*\n?)+)|(.+))/m.exec(step))
    .map(run => run[1] ?? run[2]);

  function runRelease(dir, states, error = '') {
    // MOCK: The registry is a folder with one file per package. The file holds
    // "visible", "staged" or "held" (staged, and never visible). No file: not sent.
    // npm accepts a new package as staged. A check of a staged package makes it
    // visible for the next check.
    const registry = path.join(dir, 'registry');
    const stubs = path.join(dir, 'stubs');
    fs.rmSync(registry, { recursive: true, force: true });
    fs.mkdirSync(registry);
    fs.mkdirSync(stubs, { recursive: true });
    for (const name of [...platform, 'rskim']) fs.mkdirSync(path.join(dir, 'npm', name), { recursive: true });
    for (const [name, state] of Object.entries(states)) fs.writeFileSync(path.join(registry, name), state);
    for (const log of ['attempts', 'sent', 'sleeps']) fs.writeFileSync(path.join(dir, log), '');
    const ci = path.join(dir, 'scripts', 'ci');
    if (!fs.existsSync(ci)) fs.symlinkSync(__dirname, ci);
    writeStub(path.join(stubs, 'sleep'), 'echo "$1" >> sleeps');
    writeStub(path.join(stubs, 'npm'), [
      'if [ "$1" = view ]; then name=${2%@*}; else name=${2##*/}; fi',
      'name=${name##*/}',
      '[ -f "registry/$name" ] && read -r state < "registry/$name"',
      'if [ "$1" = view ]; then [ "$state" = visible ] && echo "$VERSION"; exit; fi',
      'echo "$name" >> attempts',
      'if [ -n "$ERROR" ]; then printf "%s\\n" "$ERROR" >&2; exit 1; fi',
      'if [ "$state" = visible ]; then echo "npm error code E403" >&2; exit 1; fi',
      'if [ -n "$state" ]; then',
      '  echo "npm error code E409" >&2',
      '  echo "npm error 409 Conflict - PUT https://registry.npmjs.org/$name - Cannot publish over previously staged version \\"$VERSION\\"." >&2',
      '  exit 1',
      'fi',
      'echo "$name" >> sent',
      'echo staged > "registry/$name"',
    ].join('\n'));
    writeStub(path.join(stubs, 'curl'), [
      'for url do :; done',
      'name=${url%/*}; name=${name##*/}; name=${name#@rskim%2f}',
      '[ -f "registry/$name" ] && read -r state < "registry/$name"',
      '[ "$state" = staged ] && echo visible > "registry/$name"',
      'if [ "$state" = visible ]; then printf 200; else printf 404; fi',
    ].join('\n'));
    let result;
    for (const step of npmSteps) {
      result = spawnSync('bash', ['-e', '-c', step], {
        cwd: dir, encoding: 'utf8', timeout: 60_000,
        env: { ...process.env, PATH: `${stubs}:${process.env.PATH}`, NPM_PLATFORM_PACKAGES: configuredPackages, VERSION: FIXTURE_VERSION, ERROR: error },
      });
      assert.ifError(result.error);
      if (result.status !== 0) break;
    }
    const lines = log => fs.readFileSync(path.join(dir, log), 'utf8').split('\n').filter(Boolean);
    return { ...result, attempts: lines('attempts'), sent: lines('sent'), sleeps: lines('sleeps') };
  }

  const all = state => Object.fromEntries(platform.map(name => [name, state]));

  test('The npm release job goes on from each state of an earlier run', () => withPackageFixture(({ dir }) => {
    for (const [states, sent] of [
      [{}, [...platform, 'rskim']],
      [{ [platform[0]]: 'visible', [platform[1]]: 'staged' }, [...platform.slice(2), 'rskim']],
      [{ ...all('visible'), [platform[0]]: 'staged' }, ['rskim']],
      [{ ...all('visible'), rskim: 'staged' }, []],
      [{ ...all('visible'), rskim: 'visible' }, []],
    ]) {
      const result = runRelease(dir, states);
      assert.strictEqual(result.status, 0, result.stdout + result.stderr);
      assert.deepStrictEqual(result.sent, sent);
      assert.ok(!result.attempts.some(name => states[name] === 'visible'), 'A visible package must not be sent again');
    }
  }));

  test('Each wait of the npm release job has a limit of 60 minutes', () => {
    const waits = npmSteps.filter(step => step.includes('wait-npm-platform-packages.sh'));
    assert.strictEqual(waits.length, 2);
    for (const wait of waits) assert.match(wait, /"\$VERSION" 120 30( rskim)?$/);
  });

  test('The npm release job stops when npm holds a package back', () => withPackageFixture(({ dir }) => {
    const held = runRelease(dir, { ...all('visible'), [platform[0]]: 'held' });
    assert.strictEqual(held.status, 1);
    assert.deepStrictEqual(held.sent, [], 'The main package must not be sent');
    assert.strictEqual(held.sleeps.length, 119, 'The job must wait between the 120 checks');
    assert.ok(held.stderr.includes(`@rskim/${platform[0]}@${FIXTURE_VERSION}`), held.stderr);
    const heldMain = runRelease(dir, { ...all('visible'), rskim: 'held' });
    assert.strictEqual(heldMain.status, 1);
    assert.strictEqual(heldMain.sleeps.length, 119);
    assert.ok(heldMain.stderr.includes(`rskim@${FIXTURE_VERSION}`), heldMain.stderr);
  }));

  test('Each other npm error stops the release job', () => withPackageFixture(({ dir }) => {
    for (const error of [
      'npm error code E403\nnpm error 403 Forbidden - You cannot publish over the previously published versions',
      'npm error code E409\nnpm error 409 Conflict - Failed to save packument',
      'npm error code E409\nnpm error 409 Conflict - Cannot publish over previously staged version "0.0.1".',
      `npm error code E500\nnpm error Cannot publish over previously staged version "${FIXTURE_VERSION}".`,
      'npm error code ENEEDAUTH',
    ]) {
      const result = runRelease(dir, {}, error);
      assert.strictEqual(result.status, 1, error);
      assert.ok(result.stdout.includes(error), 'The npm text must be in the log');
      assert.doesNotMatch(result.stdout, /is sent/);
    }
  }));
} else {
  console.log('Skip the Bash release tests on Windows.');
}

// Summary
console.log('\n' + '='.repeat(50));
console.log(`${GREEN}Passed: ${testsPassed}${RESET}`);
if (testsFailed > 0) {
  console.log(`${RED}Failed: ${testsFailed}${RESET}`);
  process.exit(1);
} else {
  console.log(`${GREEN}All tests passed!${RESET}`);
  process.exit(0);
}
