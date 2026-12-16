/**
 * Local HTTP server that answers like GitHub Releases does:
 *   releases/latest/download/<asset>  -> 302 to the latest release's asset
 *   releases/download/<tag>/<asset>   -> 302 to a signed URL on another host
 *   anything else                     -> 404
 */
import { createServer } from 'node:http';

const RELEASES = 'https://github.com/ezeoli88/ai-agent-board/releases';
const ASSET_HOST = 'https://release-assets.githubusercontent.com';

/**
 * @param {{ latest?: string, releases: Record<string, Record<string, Buffer | string>> }} content
 *   `releases` maps a tag to its assets; `latest` is the tag of the latest release.
 */
export async function startFakeGitHub({ latest, releases }) {
  const requests = [];

  const server = createServer((req, res) => {
    const url = `https://${req.headers.host}${req.url}`;
    requests.push(url);

    const redirect = (location) => res.writeHead(302, { location, 'content-length': 0 }).end();

    for (const [tag, assets] of Object.entries(releases)) {
      for (const [name, body] of Object.entries(assets)) {
        const assetUrl = `${RELEASES}/download/${tag}/${name}`;
        const signedUrl = `${ASSET_HOST}/${tag}/${name}?sig=test`;

        if (tag === latest && url === `${RELEASES}/latest/download/${name}`) return redirect(assetUrl);
        if (url === assetUrl) return redirect(signedUrl);
        if (url === signedUrl) {
          res.writeHead(200, { 'content-length': Buffer.byteLength(body) });
          return res.end(body);
        }
      }
    }

    res.writeHead(404).end('Not Found');
  });

  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));

  return {
    port: server.address().port,
    /** Every URL requested so far, in order, with the host the client asked for. */
    requests,
    close() {
      server.closeAllConnections();
      return new Promise((resolve) => server.close(resolve));
    },
  };
}
