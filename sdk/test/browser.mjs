import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { access, mkdtemp, readFile, rm } from "node:fs/promises";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { extname, join, resolve, sep } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { fileURLToPath } from "node:url";

const root = resolve(fileURLToPath(new URL("../..", import.meta.url)));
const presentBenchmark = process.argv.includes("--present-benchmark");
const d3d8Benchmark = process.argv.includes("--d3d8-benchmark");
const d3d9Benchmark = process.argv.includes("--d3d9-benchmark");
const deadline = Date.now() + (presentBenchmark || d3d9Benchmark || d3d8Benchmark ? 900_000 : 45_000);
const candidates = process.env.CHROME_PATH ? [process.env.CHROME_PATH] : [
  "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
  "/usr/bin/google-chrome",
  "/usr/bin/chromium",
];
let chrome;
for (const candidate of candidates) {
  try {
    await access(candidate);
    chrome = candidate;
    break;
  } catch {
    // Try the next standard installation path.
  }
}
assert(chrome, "set CHROME_PATH to a Chromium or Chrome executable");

const contentTypes = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".mjs": "text/javascript; charset=utf-8",
  ".wasm": "application/wasm",
  ".wgsl": "text/plain; charset=utf-8",
};
const server = createServer(async (request, response) => {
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
const profile = await mkdtemp(join(tmpdir(), "ringdx-browser-"));
let child;
let connection;
let browserLog = "";

try {
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  child = spawn(chrome, [
    "--headless",
    "--no-first-run",
    "--no-default-browser-check",
    "--remote-debugging-port=0",
    `--user-data-dir=${profile}`,
    "about:blank",
  ], { stdio: ["ignore", "ignore", "pipe"] });
  child.stderr.setEncoding("utf8").on("data", (chunk) => {
    browserLog = (browserLog + chunk).slice(-8192);
  });

  const portFile = join(profile, "DevToolsActivePort");
  let debuggingPort;
  while (!debuggingPort && Date.now() < deadline && child.exitCode === null) {
    try {
      debuggingPort = Number((await readFile(portFile, "utf8")).split("\n", 1)[0]);
    } catch {
      await delay(100);
    }
  }
  assert(debuggingPort, "Chrome remote debugging did not start");
  const targets = await fetch(`http://127.0.0.1:${debuggingPort}/json/list`, {
    signal: AbortSignal.timeout(5000),
  }).then((response) => response.json());
  const page = targets.find((target) => target.type === "page");
  assert(page, "Chrome did not expose a page");

  connection = new WebSocket(page.webSocketDebuggerUrl);
  await once(connection, "open");
  const pending = new Map();
  let sequence = 0;
  let loaded;
  connection.addEventListener("message", ({ data }) => {
    const message = JSON.parse(data);
    if (message.method === "Page.loadEventFired") {
      loaded?.();
    }
    const call = pending.get(message.id);
    if (call) {
      clearTimeout(call.timeout);
      pending.delete(message.id);
      if (message.error) {
        call.reject(new Error(message.error.message));
      } else {
        call.resolve(message.result);
      }
    }
  });
  function call(method, params) {
    const id = ++sequence;
    return new Promise((resolve, reject) => {
      pending.set(id, {
        resolve,
        reject,
        timeout: setTimeout(() => {
          pending.delete(id);
          reject(new Error(`Chrome timed out during ${method}`));
        }, Math.max(1, deadline - Date.now())),
      });
      connection.send(JSON.stringify({ id, method, params }));
    });
  }
  await call("Page.enable");
  const loadEvent = new Promise((resolve) => { loaded = resolve; });
  const suffix = d3d8Benchmark ? "?d3d8-benchmark" : d3d9Benchmark ? "?d3d9-benchmark" : presentBenchmark ? "?present-benchmark" : process.argv.includes("--shaders") ? "?shaders" : "";
  const location = `http://127.0.0.1:${server.address().port}/sdk/test/browser.html${suffix}`;
  await call("Page.navigate", { url: location });
  let timer;
  try {
    await Promise.race([
      loadEvent,
      new Promise((_, reject) => {
        timer = setTimeout(() => reject(new Error("Chrome page load timed out")), 10_000);
      }),
    ]);
  } finally {
    clearTimeout(timer);
  }
  const result = await call("Runtime.evaluate", {
    expression: "globalThis.result",
    awaitPromise: true,
    returnByValue: true,
  });
  const report = result.result.value;
  assert(report?.ok, JSON.stringify(report ?? result.exceptionDetails ?? result.result));
  console.log(report.details);
} catch (error) {
  throw new Error(`${error.message}\n${browserLog}`, { cause: error });
} finally {
  connection?.close();
  if (child && child.exitCode === null && child.signalCode === null) {
    const exited = once(child, "exit");
    child.kill();
    await Promise.race([exited, delay(2000)]);
  }
  server.close();
  await rm(profile, { recursive: true, force: true, maxRetries: 3 });
}
