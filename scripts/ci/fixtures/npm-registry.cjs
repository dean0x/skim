// MOCK: Serve registry responses without a network connection.
const crypto = require('crypto');
const fs = require('fs');
const https = require('https');
const { EventEmitter } = require('events');
const { Readable } = require('stream');

const mode = process.env.RSKIM_TEST_REGISTRY;
const TARBALL = 'https://registry.npmjs.org/@rskim/fixture.tgz';
const HTTP_TARBALL = 'http://registry.npmjs.org/@rskim/fixture.tgz';

if (mode === 'unsupported') {
  Object.defineProperty(process, 'platform', { value: 'unsupported' });
}

function registryResponse(url) {
  if (mode === 'missing' || mode === 'unsupported') {
    return { statusCode: 404 };
  }
  if (mode === 'http-redirect' && url === TARBALL) {
    return { statusCode: 302, headers: { location: HTTP_TARBALL } };
  }
  const archive = fs.readFileSync('fixture.tgz');
  if (url === TARBALL || url === HTTP_TARBALL) {
    return Object.assign(Readable.from([archive]), { statusCode: 200 });
  }

  const dist = { tarball: TARBALL };
  const sha256 = crypto.createHash('sha256').update(archive).digest('base64');
  const sha512 = crypto.createHash('sha512').update(archive).digest('base64');
  const otherSha512 = crypto.createHash('sha512').update('other file').digest('base64');
  if (mode === 'integrity-mismatch') {
    dist.integrity = `sha256-${sha256} sha512-${otherSha512}`;
  } else if (mode === 'no-sha512') {
    dist.integrity = `sha256-${sha256}`;
  } else if (mode !== 'missing-integrity') {
    dist.integrity = `sha256-${sha256} sha512-${otherSha512} sha512-${sha512}`;
  }
  return Object.assign(Readable.from([JSON.stringify({ dist })]), { statusCode: 200 });
}

https.get = (url, callback) => {
  fs.appendFileSync('requests', `${url}\n`);
  setImmediate(() => callback(registryResponse(url)));
  return new EventEmitter();
};
