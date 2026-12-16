/**
 * Sends every https.get() to the fake GitHub on localhost, so tests never reach
 * the network. Works as a `node --import` preload and as a normal import.
 *
 * The real host travels in the Host header: the server can tell github.com from
 * the host its assets redirect to.
 */
import http from 'node:http';
import https from 'node:https';
import { syncBuiltinESMExports } from 'node:module';

https.get = (url, onResponse) => {
  const { host, pathname, search } = new URL(url);
  return http.get(
    {
      host: '127.0.0.1',
      port: process.env.FAKE_GITHUB_PORT,
      path: pathname + search,
      headers: { host },
    },
    onResponse
  );
};

// Updates the `get` that download.js imports by name
syncBuiltinESMExports();
