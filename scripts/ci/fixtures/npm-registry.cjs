// MOCK: Serve HTTP 404 without a network connection.
const fs = require('fs');
const https = require('https');
const { EventEmitter } = require('events');

if (process.env.RSKIM_TEST_REGISTRY === 'unsupported') {
  Object.defineProperty(process, 'platform', { value: 'unsupported' });
}

https.get = (url, callback) => {
  fs.appendFileSync('requests', `${url}\n`);
  process.nextTick(() => callback({ statusCode: 404 }));
  return new EventEmitter();
};
