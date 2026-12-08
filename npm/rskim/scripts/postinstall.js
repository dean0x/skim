#!/usr/bin/env node
/**
 * Postinstall script for rskim npm package.
 *
 * This script runs after `npm install` to ensure the binary is available.
 * It downloads the platform-specific binary as a fallback if the optional
 * dependency failed to install (common with npm's optional deps).
 *
 * IMPORTANT: This script only uses Node.js built-in modules (no dependencies).
 */
const { execSync, spawn } = require('child_process');
const crypto = require('crypto');
const fs = require('fs');
const path = require('path');
const https = require('https');
const os = require('os');

// This path must match FALLBACK_REL in bin/skim.
const FALLBACK_REL = ['native', process.platform === 'win32' ? 'skim.exe' : 'skim'];

/**
 * Detect if running on musl-based Linux
 *
 * ARCHITECTURE NOTE: This function is intentionally duplicated in bin/skim.
 * Postinstall scripts run before node_modules is fully available, so this script
 * must be self-contained with no external dependencies. Do not extract to a shared
 * module - it would break postinstall execution.
 */
function isMusl() {
  if (process.platform !== 'linux') {
    return false;
  }

  try {
    const osRelease = fs.readFileSync('/etc/os-release', 'utf8');
    if (osRelease.includes('Alpine')) {
      return true;
    }
  } catch {
    // Continue checking
  }

  try {
    const lddOutput = execSync('ldd --version 2>&1 || true', { encoding: 'utf8' });
    if (lddOutput.includes('musl')) {
      return true;
    }
  } catch {
    // Continue checking
  }

  try {
    const files = fs.readdirSync('/lib');
    if (files.some(f => f.startsWith('ld-musl'))) {
      return true;
    }
  } catch {
    // Not musl
  }

  return false;
}

/**
 * Get platform-specific package name
 */
function getPlatformPackage() {
  const platform = process.platform;
  const arch = process.arch;
  const musl = isMusl();

  const packages = {
    'darwin-arm64': '@rskim/cli-darwin-arm64',
    'darwin-x64': '@rskim/cli-darwin-x64',
    'linux-arm64': musl ? '@rskim/cli-linux-arm64-musl' : '@rskim/cli-linux-arm64',
    'linux-x64': musl ? '@rskim/cli-linux-x64-musl' : '@rskim/cli-linux-x64',
    'win32-x64': '@rskim/cli-win32-x64',
  };

  return packages[`${platform}-${arch}`];
}

/**
 * Check if platform package is already installed using walktree algorithm.
 *
 * Walks up the directory tree looking for node_modules containing the platform package.
 * This approach is package-manager agnostic and works with npm, pnpm, yarn (classic & berry),
 * bun, and arbitrary monorepo nesting depths.
 */
function isPlatformPackageInstalled(packageName) {
  const binaryName = process.platform === 'win32' ? 'skim.exe' : 'skim';
  let currentDir = __dirname;

  // Walk up the directory tree looking for node_modules
  for (let i = 0; i < 10; i++) {
    const candidate = path.join(currentDir, 'node_modules', packageName, binaryName);
    if (fs.existsSync(candidate)) {
      return true;
    }
    const parent = path.dirname(currentDir);
    if (parent === currentDir) break; // Hit filesystem root
    currentDir = parent;
  }

  return false;
}

/**
 * Check if fallback binary already exists
 */
function isFallbackInstalled() {
  return fs.existsSync(fallbackPath());
}

function fallbackPath() {
  return path.join(__dirname, '..', ...FALLBACK_REL);
}

// Follow HTTPS redirects to these hosts and their subdomains.
const TRUSTED_DOMAINS = [
  'registry.npmjs.org',
  'registry.yarnpkg.com',
  'registry.npmmirror.com',
];

/**
 * Validate that a URL is within trusted domains
 */
function isUrlTrusted(urlString) {
  try {
    const url = new URL(urlString);
    return url.protocol === 'https:' &&
      TRUSTED_DOMAINS.some(domain => url.hostname === domain || url.hostname.endsWith('.' + domain));
  } catch {
    return false;
  }
}

/**
 * Download file with redirect handling
 */
function downloadToFile(url, destPath, maxRedirects = 5) {
  return new Promise((resolve, reject) => {
    if (maxRedirects <= 0) {
      reject(new Error('Too many redirects'));
      return;
    }

    const file = fs.createWriteStream(destPath);

    https.get(url, (response) => {
      if (response.statusCode >= 300 && response.statusCode < 400 && response.headers.location) {
        const redirectUrl = response.headers.location;
        if (!isUrlTrusted(redirectUrl)) {
          file.close(() => reject(new Error('Redirect URL must use HTTPS and an allowed host')));
          return;
        }

        file.close();
        fs.unlinkSync(destPath);
        downloadToFile(redirectUrl, destPath, maxRedirects - 1)
          .then(resolve)
          .catch(reject);
        return;
      }

      if (response.statusCode !== 200) {
        file.close();
        fs.unlinkSync(destPath);
        reject(new Error(`HTTP ${response.statusCode}: ${url}`));
        return;
      }

      response.pipe(file);
      file.on('finish', () => {
        file.close();
        resolve();
      });
      file.on('error', (err) => {
        file.close();
        fs.unlinkSync(destPath);
        reject(err);
      });
    }).on('error', (err) => {
      file.close();
      try { fs.unlinkSync(destPath); } catch {}
      reject(err);
    });
  });
}

/**
 * Get the tarball URL and integrity from the npm registry.
 * Uses the abbreviated metadata endpoint (/{package}/{version}) for efficiency.
 */
async function getPackageTarballUrl(packageName, version) {
  return new Promise((resolve, reject) => {
    // Use abbreviated metadata endpoint - returns only the specific version data
    const url = `https://registry.npmjs.org/${encodeURIComponent(packageName)}/${encodeURIComponent(version)}`;

    https.get(url, (response) => {
      if (response.statusCode !== 200) {
        reject(new Error(`Failed to fetch package info: HTTP ${response.statusCode}`));
        return;
      }

      let data = '';
      response.on('data', chunk => data += chunk);
      response.on('end', () => {
        try {
          const versionData = JSON.parse(data);
          if (!versionData.dist || !versionData.dist.tarball) {
            reject(new Error(`Tarball URL not found for ${packageName}@${version}`));
            return;
          }
          const { tarball, integrity } = versionData.dist;
          resolve({ tarball, integrity });
        } catch (e) {
          reject(new Error(`Failed to parse package info: ${e.message}`));
        }
      });
    }).on('error', reject);
  });
}

async function verifyTarballIntegrity(tarballPath, integrity) {
  if (typeof integrity !== 'string' || !integrity.trim()) {
    return Promise.reject(new Error('Tarball integrity is missing'));
  }

  const expected = integrity.split(/\s+/)
    .map(entry => /^sha512-([A-Za-z0-9+/_-]{86}(?:==)?)$/.exec(entry))
    .filter(Boolean)
    .map(([, digest]) => Buffer.from(digest, 'base64'));
  if (expected.length === 0) {
    return Promise.reject(new Error('Tarball integrity has no SHA-512 digest'));
  }

  const hash = crypto.createHash('sha512');
  for await (const chunk of fs.createReadStream(tarballPath)) {
    hash.update(chunk);
  }
  const actual = hash.digest();
  if (!expected.some(digest => digest.length === actual.length && crypto.timingSafeEqual(digest, actual))) {
    return Promise.reject(new Error('Tarball integrity does not match'));
  }
}

/**
 * Extract binary from npm tarball using system tar command
 */
async function extractBinaryFromTarball({ tarball, integrity }, destPath) {
  const binaryName = process.platform === 'win32' ? 'skim.exe' : 'skim';

  // Create a temporary directory for extraction
  const tempDir = fs.mkdtempSync(path.join(os.tmpdir(), 'rskim-'));
  const tarballPath = path.join(tempDir, 'package.tgz');

  try {
    // Download the tarball
    await downloadToFile(tarball, tarballPath);
    await verifyTarballIntegrity(tarballPath, integrity);

    // Extract using system tar command
    // The tarball contains: package/<binaryName>
    await new Promise((resolve, reject) => {
      const tarArgs = ['-xzf', tarballPath, '-C', tempDir];
      const tar = spawn('tar', tarArgs, { stdio: 'inherit' });
      tar.on('close', (code) => {
        if (code === 0) {
          resolve();
        } else {
          reject(new Error(`tar exited with code ${code}`));
        }
      });
      tar.on('error', reject);
    });

    // Find the extracted binary (it will be in package/<binaryName>)
    const extractedBinary = path.join(tempDir, 'package', binaryName);
    if (!fs.existsSync(extractedBinary)) {
      throw new Error(`Binary not found in tarball: ${binaryName}`);
    }

    // Ensure destination directory exists
    const destDir = path.dirname(destPath);
    if (!fs.existsSync(destDir)) {
      fs.mkdirSync(destDir, { recursive: true });
    }

    // Copy to destination
    fs.copyFileSync(extractedBinary, destPath);

    // Make executable (Unix only)
    if (process.platform !== 'win32') {
      fs.chmodSync(destPath, 0o755);
    }
  } finally {
    // Cleanup temp directory
    try {
      fs.rmSync(tempDir, { recursive: true, force: true });
    } catch {
      // Ignore cleanup errors
    }
  }
}

/**
 * Main postinstall logic
 */
async function main() {
  const packageName = getPlatformPackage();

  if (!packageName) {
    console.log('rskim: Skip download: the platform is not supported.');
    return;
  }

  if (isPlatformPackageInstalled(packageName)) {
    console.log(`rskim: Skip download: ${packageName} is present.`);
    return;
  }

  if (isFallbackInstalled()) {
    console.log('rskim: Skip download: the native fallback is present.');
    return;
  }

  // Read our version from package.json
  const pkgJson = JSON.parse(fs.readFileSync(path.join(__dirname, '..', 'package.json'), 'utf8'));
  const version = pkgJson.version;

  console.log(`rskim: Downloading ${packageName}@${version}...`);

  try {
    const tarballInfo = await getPackageTarballUrl(packageName, version);
    await extractBinaryFromTarball(tarballInfo, fallbackPath());
    console.log('rskim: Binary downloaded successfully');
  } catch (error) {
    // Non-fatal - wrapper will show helpful error at runtime
    console.warn(`rskim: Failed to download binary: ${error.message}`);
    console.warn('rskim: You may need to install via: cargo install rskim');
  }
}

if (require.main === module) {
  main().catch(error => {
    // Keep install success. The launcher reports a missing binary.
    console.warn(`rskim postinstall: ${error.message}`);
  });
}

module.exports = { isFallbackInstalled, fallbackPath };
