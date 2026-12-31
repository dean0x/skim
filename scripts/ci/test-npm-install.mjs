#!/usr/bin/env node
/**
 * Install the packed npm packages with npm, and check the `skim` command.
 *
 * Usage: node scripts/ci/test-npm-install.mjs target/<folder>/skim
 *
 * It runs only in CI, because it runs `npm install -g`. The prefix, the npm cache
 * and the home folder are new temporary folders.
 *
 * macOS and Linux: `skim init` replaces the Node script with the native program.
 * An update brings the script back. The command and the hook work in each state.
 * `skim doctor` accepts the script, and reports another install.
 * Windows: the command always starts through the Node script, and `skim init`
 * refuses.
 */
import assert from 'assert';
import { spawnSync } from 'child_process';
import fs from 'fs';
import os from 'os';
import path from 'path';
import { fileURLToPath } from 'url';

const ROOT = path.join(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const WINDOWS = process.platform === 'win32';
const BINARY_NAME = WINDOWS ? 'skim.exe' : 'skim';
const PLATFORM_PACKAGE = `cli-${process.platform}-${process.arch}`;
const TIMEOUT = 180_000;
/** A published version with the Node script and without the replacement. */
const OLD_VERSION = '3.19.0';

if (!process.env.CI) {
  console.error('test-npm-install: it runs `npm install -g`, so it runs only in CI.');
  process.exit(2);
}
const binary = path.resolve(process.argv[2] ?? '');
if (!binary.startsWith(path.join(ROOT, 'target') + path.sep) || path.basename(binary) !== BINARY_NAME) {
  console.error(`Usage: node scripts/ci/test-npm-install.mjs target/<folder>/${BINARY_NAME}`);
  process.exit(2);
}

const nodeDir = path.dirname(process.execPath);
const npmCli = path.join(nodeDir, ...(WINDOWS ? [] : ['..', 'lib']), 'node_modules', 'npm', 'bin', 'npm-cli.js');
const work = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'rskim-npm-install-')));
const home = path.join(work, 'home');
fs.mkdirSync(home);

const inherited = Object.fromEntries(
  ['SystemRoot', 'SystemDrive', 'ComSpec', 'PATHEXT', 'TEMP', 'TMP', 'ProgramData']
    .filter(name => process.env[name])
    .map(name => [name, process.env[name]]));
const env = {
  ...inherited,
  PATH: `${nodeDir}${path.delimiter}${process.env.PATH}`,
  HOME: home,
  USERPROFILE: home,
  APPDATA: path.join(home, 'AppData', 'Roaming'),
  LOCALAPPDATA: path.join(home, 'AppData', 'Local'),
  SKIM_DISABLE_ANALYTICS: '1',
  npm_config_cache: path.join(work, 'npm-cache'),
  npm_config_audit: 'false',
  npm_config_fund: 'false',
  npm_config_update_notifier: 'false',
};

/** Run a command that starts, and return its result with each exit status. */
function exec(command, args, options = {}) {
  const result = spawnSync(command, args, { cwd: home, env, encoding: 'utf8', timeout: TIMEOUT, ...options });
  assert.ifError(result.error);
  return result;
}

const report = (command, result) =>
  `${command}: exit ${result.status}\n${result.stdout}\n${result.stderr}`;

function run(command, args, options) {
  const result = exec(command, args, options);
  assert.strictEqual(result.status, 0, report(`${command} ${args.join(' ')}`, result));
  return result.stdout;
}

const npm = (prefix, ...args) => run(process.execPath, [npmCli, ...args, '--prefix', prefix]);

function step(name, fn) {
  fn();
  console.log(`✓ ${name}`);
}

/** Pack `rskim` and its platform package at `version`, and return the file of `rskim`. */
function pack(version) {
  const stage = path.join(work, `stage-${version}`);
  const packDir = folder => {
    const [{ filename }] = JSON.parse(
      run(process.execPath, [npmCli, 'pack', '--json', '--pack-destination', stage], { cwd: folder }));
    return path.join(stage, filename.replace('@', '').replace('/', '-'));
  };
  const edit = (folder, change) => {
    const file = path.join(folder, 'package.json');
    fs.writeFileSync(file, JSON.stringify({ ...JSON.parse(fs.readFileSync(file, 'utf8')), version, ...change }));
  };

  const platformDir = path.join(stage, PLATFORM_PACKAGE);
  fs.cpSync(path.join(ROOT, 'npm', PLATFORM_PACKAGE), platformDir, { recursive: true });
  fs.copyFileSync(binary, path.join(platformDir, BINARY_NAME));
  fs.chmodSync(path.join(platformDir, BINARY_NAME), 0o755);
  edit(platformDir, {});

  const mainDir = path.join(stage, 'rskim');
  fs.cpSync(path.join(ROOT, 'npm', 'rskim'), mainDir, { recursive: true });
  edit(mainDir, { optionalDependencies: { [`@rskim/${PLATFORM_PACKAGE}`]: `file:${packDir(platformDir)}` } });
  return packDir(mainDir);
}

const version = run(binary, ['--version']).trim().split(/\s+/)[1];
assert.match(version, /^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$/);
const newerVersion = version.replace(/^(\d+\.\d+\.)(\d+)/, (_, start, last) => `${start}${Number(last) + 1}`);

function install(prefix) {
  const packageDir = path.join(prefix, ...(WINDOWS ? [] : ['lib']), 'node_modules', 'rskim');
  const binDir = WINDOWS ? prefix : path.join(prefix, 'bin');
  const commandPath = name => path.join(binDir, WINDOWS ? `${name}.cmd` : name);
  const launcher = path.join(packageDir, 'bin', 'skim');
  const native = path.join(packageDir, 'node_modules', '@rskim', PLATFORM_PACKAGE, BINARY_NAME);
  const start = (via, name, args, options = {}) => WINDOWS
    ? via(`"${commandPath(name)}"`, args, { shell: true, ...options })
    : via(commandPath(name), args, options);
  const skim = (args, options, name = 'skim') => start(run, name, args, options);
  const skimResult = (args, options) => start(exec, 'skim', args, options);
  const isScript = () => fs.readFileSync(launcher).subarray(0, 19).toString() === '#!/usr/bin/env node';
  const checkCommand = expected => {
    for (const name of ['skim', 'rskim']) {
      assert.strictEqual(skim(['--version'], {}, name).trim().split(/\s+/)[1], expected, name);
    }
    assert.strictEqual(skim(['-', '--language=rust'], { input: 'fn main() {}\n' }).includes('fn main'), true);
  };
  return { prefix, packageDir, binDir, launcher, native, skim, skimResult, isScript, checkCommand };
}

function runHook() {
  const input = JSON.stringify({
    session_id: 'npm-install-test', cwd: home, hook_event_name: 'PreToolUse',
    tool_name: 'Bash', tool_input: { command: 'git status' },
  });
  // The hook must work without Node on its PATH.
  const output = run('bash', [path.join(home, '.claude', 'hooks', 'skim-rewrite.sh')], {
    input, env: { ...env, PATH: '/usr/bin:/bin' },
  });
  assert.ok(output.includes('skim git status'), output);
}

const pinnedPath = () => /^export SKIM_HOOK_BINARY='(.*)'$/m
  .exec(fs.readFileSync(path.join(home, '.claude', 'hooks', 'skim-rewrite.sh'), 'utf8'))[1];

const INIT = ['init', '--agent', 'claude-code'];
const init = (target, ...args) => target.skim([...INIT, ...args]);

/** `env` with `dirs` first on its `PATH`. */
const withPath = dirs => ({ ...env, PATH: [...dirs, env.PATH].join(path.delimiter) });

/** Run `skim doctor` of `target` with `dirs` first on `PATH`, and check its exit status. */
function doctor(target, dirs, status) {
  const result = target.skimResult(['doctor'], { env: withPath(dirs) });
  assert.strictEqual(result.status, status, report('skim doctor', result));
  return result.stdout;
}

function checkUninstall(target) {
  npm(target.prefix, 'uninstall', '-g', 'rskim');
  assert.ok(!fs.existsSync(target.packageDir), 'The package folder must be gone');
  const left = fs.existsSync(target.binDir)
    ? fs.readdirSync(target.binDir).filter(name => name.includes('skim')) : [];
  assert.deepStrictEqual(left, []);
}

function testUnix(packed, newer) {
  const target = install(path.join(work, 'prefix'));
  const same = (left, right) => fs.statSync(left).ino === fs.statSync(right).ino;
  const checkNative = () => {
    assert.ok(!target.isScript());
    assert.ok(same(target.launcher, target.native));
    assert.deepStrictEqual(fs.readdirSync(path.dirname(target.launcher)), ['skim']);
    target.checkCommand(version);
    assert.strictEqual(pinnedPath(), target.native);
    runHook();
  };

  step(`${OLD_VERSION} from the registry works, with its hook`, () => {
    npm(target.prefix, 'install', '-g', `rskim@${OLD_VERSION}`);
    init(target);
    target.checkCommand(OLD_VERSION);
    // An update keeps this path, so the old hook stays correct.
    assert.strictEqual(pinnedPath(), target.native);
    runHook();
  });
  step('An update keeps the script, and the old hook works', () => {
    npm(target.prefix, 'install', '-g', packed);
    assert.ok(target.isScript());
    target.checkCommand(version);
    runHook();
  });
  step('A dry run changes nothing', () => {
    assert.match(init(target, '--dry-run'), /Would make the skim command start without Node/);
    assert.ok(target.isScript());
  });
  step('skim init changes only the script of its own install', () => {
    const others = [`rskim@${OLD_VERSION}`, packed].map((spec, index) => {
      const other = install(path.join(work, `other-prefix-${index}`));
      npm(other.prefix, 'install', '-g', spec);
      assert.ok(other.isScript());
      return { ...other, expected: spec === packed ? version : OLD_VERSION };
    });
    // A `skim init` that finds the script through PATH changes the wrong install.
    const output = target.skim(INIT, { env: withPath(others.map(other => other.binDir)) });
    assert.match(output, /The skim command now starts without Node/);
    checkNative();
    assert.match(doctor(target, [target.binDir], 0), /\[running\]/);
    for (const other of others) {
      assert.ok(other.isScript(), `${other.expected} must keep its script`);
      other.checkCommand(other.expected);
      assert.match(doctor(target, [other.binDir, target.binDir], 1), /WINS — not the running binary/);
      checkUninstall(other);
    }
  });
  step('A second skim init and npm rebuild keep the native program', () => {
    assert.doesNotMatch(init(target), /without Node/);
    npm(target.prefix, 'rebuild', '-g');
    npm(target.prefix, 'ls', '-g');
    checkNative();
  });
  step('An update after the replacement brings the script back, and the hook works', () => {
    npm(target.prefix, 'install', '-g', newer);
    assert.ok(target.isScript());
    target.checkCommand(version);
    runHook();
    assert.doesNotMatch(init(target), /without Node/, 'The program and the package have different versions');
    assert.ok(target.isScript());
    assert.match(doctor(target, [target.binDir], 0), /starts the running binary through Node/);
  });
  step('The next skim init replaces the script again', () => {
    npm(target.prefix, 'install', '-g', packed);
    assert.ok(target.isScript());
    init(target);
    checkNative();
  });
  step('skim init --uninstall leaves a command that works', () => {
    init(target, '--uninstall', '--yes');
    target.checkCommand(version);
  });
  step('npm uninstall removes all files', () => checkUninstall(target));
  step('An install without install scripts works in both states', () => {
    npm(target.prefix, 'install', '-g', '--ignore-scripts', packed);
    assert.ok(target.isScript());
    target.checkCommand(version);
    init(target);
    checkNative();
    checkUninstall(target);
  });
  step('A project install keeps the script', () => {
    const project = path.join(work, 'project');
    fs.mkdirSync(project);
    npm(project, 'install', packed);
    const local = path.join(project, 'node_modules', 'rskim', 'bin', 'skim');
    const command = path.join(project, 'node_modules', '.bin', 'skim');
    assert.doesNotMatch(run(command, ['init', '--agent', 'claude-code']), /without Node/);
    assert.ok(fs.readFileSync(local, 'utf8').startsWith('#!/usr/bin/env node'));
    assert.ok(run(command, ['--version']).includes(version));
  });
}

function testWindows(packed, newer) {
  const target = install(path.join(work, 'prefix'));
  step('The command works through the script', () => {
    npm(target.prefix, 'install', '-g', packed);
    target.checkCommand(version);
  });
  step('skim init refuses, and the script stays and works', () => {
    const result = target.skimResult(INIT);
    assert.strictEqual(result.status, 1, report('skim init', result));
    assert.match(result.stderr, /skim init is only supported on Unix systems/);
    assert.ok(target.isScript());
    target.checkCommand(version);
  });
  step('An update and an uninstall work', () => {
    npm(target.prefix, 'install', '-g', newer);
    target.checkCommand(version);
    checkUninstall(target);
  });
  step('An install without install scripts works', () => {
    npm(target.prefix, 'install', '-g', '--ignore-scripts', packed);
    target.checkCommand(version);
    checkUninstall(target);
  });
}

try {
  console.log(`npm ${run(process.execPath, [npmCli, '--version']).trim()}, skim ${version}, ${PLATFORM_PACKAGE}`);
  (WINDOWS ? testWindows : testUnix)(pack(version), pack(newerVersion));
} finally {
  fs.rmSync(work, { recursive: true, force: true, maxRetries: 5 });
}
