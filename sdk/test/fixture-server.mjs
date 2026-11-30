import { readFile } from "node:fs/promises";
import { createServer } from "node:http";
import { extname, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(fileURLToPath(new URL("../..", import.meta.url)));
const contentTypes = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".mjs": "text/javascript; charset=utf-8",
  ".wasm": "application/wasm",
  ".wgsl": "text/plain; charset=utf-8",
};
export const server = createServer(async (request, response) => {
  try {
    const pathname = new URL(request.url, "http://localhost").pathname;
    const fixturePath = /^\/sdk\/(?:index\.js|pkg\/ringdx(?:\.js|_bg\.wasm)|test\/(?:browser\.html|(?:ex-present|d3d8|d3d9)-benchmark\.mjs|(?:browser|programmed|shader|texture|ex)-fixture\.mjs))$/;
    const shaderPath = /^\/src\/webgpu\/(?:pixel|clear|blit|draw|combine|present|scale|occlusion)\.wgsl$/;
    const path = resolve(root, "." + pathname);
    if ((!fixturePath.test(pathname) && !shaderPath.test(pathname)) || !path.startsWith(root + sep)) {
      response.writeHead(404).end();
      return;
    }
    const data = await readFile(path);
    response.writeHead(200, { "Content-Type": contentTypes[extname(path)] ?? "text/plain" }).end(data);
  } catch {
    response.writeHead(404).end();
  }
});
