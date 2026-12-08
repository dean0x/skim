// MOCK: Serve the postinstall fixture responses without a network connection.
const fs = require('fs');
const https = require('https');
const { EventEmitter } = require('events');
const { Readable } = require('stream');

const mode = process.env.RSKIM_TEST_REGISTRY;
if (mode === 'unsupported') Object.defineProperty(process, 'platform', { value: 'unsupported' });

https.get = (url, callback) => {
  fs.appendFileSync('requests', `${url}\n`);
  const request = new EventEmitter();
  const tarball = 'https://registry.npmjs.org/fixture.tgz';
  const foreign = 'https://example.invalid/fixture.tgz';
  const metadata = { dist: { tarball: mode === 'foreign' ? foreign : tarball } };
  let response = Readable.from([Buffer.from(JSON.stringify(metadata))]);
  if (mode === 'invalid') response = Readable.from([Buffer.from('{')]);
  if (mode === 'no-url') response = Readable.from([Buffer.from('{}')]);
  if (mode === 'large') response = Readable.from([Buffer.alloc(1024 * 1024 + 1)]);
  let status = 200;
  let headers = {};
  if (mode === 'missing' || url === foreign) status = 404;
  if (mode === 'timeout') {
    // Use a short clock for the same request deadline.
    const setTimer = global.setTimeout;
    global.setTimeout = fn => setTimer(fn, 1);
    request.destroy = error => { request.emit('error', error); request.emit('close'); };
    return request;
  }
  if (url === tarball) {
    if (mode === 'archive') response = fs.createReadStream('fixture.tgz');
    if (mode === 'partial') {
      response = new Readable({ read() { this.destroy(new Error('Incomplete transfer.')); } });
    }
    if (mode === 'redirect') {
      status = 302;
      headers = { location: foreign };
    }
  }
  response.statusCode = status;
  response.headers = headers;
  response.once('close', () => request.emit('close'));
  process.nextTick(() => callback(response));
  return request;
};
