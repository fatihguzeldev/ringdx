import { createHash } from "node:crypto";
import { spawn, execFileSync } from "node:child_process";
import { createServer } from "node:http";
import { readFile, writeFile, mkdtemp, rm } from "node:fs/promises";
import { once } from "node:events";
import { tmpdir, platform, release } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url)),
  root = resolve(here, "../..");
const example = process.env.WORKLOADS === "canvas" ? "canvas_fixture" : "browser_fixture";
const target = JSON.parse(
  execFileSync("cargo", ["metadata", "--format-version=1", "--no-deps"], {
    cwd: root,
  }),
).target_directory;
execFileSync(
  "cargo",
  [
    "build",
    "--release",
    "--target",
    "wasm32-unknown-unknown",
    "--example",
    example,
  ],
  { cwd: root, stdio: "inherit" },
);
const output = join(target, example === "canvas_fixture" ? "canvas-fixture" : "browser-fixture");
execFileSync(
  process.env.WASM_BINDGEN || "wasm-bindgen",
  [
    join(
      target,
      `wasm32-unknown-unknown/release/examples/${example}.wasm`,
    ),
    "--target",
    "web",
    "--out-name",
    "browser_fixture",
    "--out-dir",
    output,
    "--no-typescript",
  ],
  { stdio: "inherit" },
);
const chrome =
  process.env.CHROME ||
  (platform() === "darwin"
    ? "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
    : "google-chrome");
const profiles = {
  canvas: ["canvas.mjs", "canvas-samples.json", 3, 30],
  "browser-profiles": ["browser_profiles.mjs", "browser-profiles.json", 0, 1],
  "modern-verification": ["modern_verification.mjs", "modern-verification.json", 0, 1],
  dense: ["dense-resident.mjs", "dense-samples.json", 0, 8],
  lifecycle: ["lifecycle.mjs", "lifecycle.json", 0, 1],
  "geometry-windows": ["geometry_windows.mjs", "geometry-windows.json", 0, 1],
  paired: ["measure.mjs", "paired-samples.json", 120, 600],
  standard: ["measure.mjs", "samples.json", 120, 600],
  exact: ["exact-pipeline.mjs", "exact-samples.json", 120, 600],
  corpus: ["shader_corpus.mjs", "shader-corpus.json", 0, 4096],
  1: ["workloads.mjs", "workload-samples.json", 10, 30],
  heavy: ["workloads.mjs", "heavy-samples.json", 3, 30],
  mutation: ["workloads.mjs", "mutation-samples.json", 10, 30],
  dd: ["dd_workloads.mjs", "dd-samples.json", 3, 30],
  presentation: ["present_workloads.mjs", "present-samples.json", 10, 1000],
  "dxgi-history": ["dxgi_history_workload.mjs", "dxgi-history-samples.json", 8, 40],
  d3d10: ["d3d10_workload.mjs", "d3d10-samples.json", 3, 30],
  "d3d11-2": ["d3d11_2_workload.mjs", "d3d11-2-samples.json", 3, 30],
  "d3d11-2-streaming": ["d3d11_2_streaming.mjs", "d3d11-2-streaming-samples.json", 120, 600],
  "d3d11-3": ["d3d11_3_workload.mjs", "d3d11-3-samples.json", 3, 12],
  programmed: ["programmed_workloads.mjs", "programmed-samples.json", 3, 30],
  execute: ["execute_workload.mjs", "execute-samples.json", 3, 30],
  "constant-ranges": ["constant-ranges.mjs", "constant-range-samples.json", 0, 1],
  "typed-atomic": ["typed-atomic-workloads.mjs", "typed-atomic-samples.json", 0, 1],
};
const profile = process.env.WORKLOADS || "standard";
if (!Object.hasOwn(profiles, profile))
  throw Error("unknown WORKLOADS value " + profile);
const [entry, filename, defaultWarm, defaultSamples] = profiles[profile];
const files = [
  ["/", [join(here, "fixture.html"), "text/html"]],
  ...["measure.mjs", "canvas_range.mjs", "gpu_observer.mjs", "reference.mjs", "gpu-time.mjs", "paired.mjs", "d3d10_draw_auto.mjs", "fences.mjs"].map((n) => [
    "/" + n,
    [join(here, n === "measure.mjs" ? entry : n), "text/javascript"],
  ]),
  ["/webcodecs.mjs", [join(here, "webcodecs.mjs"), "text/javascript"]],
  ["/codec.mjs", [join(root, "src/webgpu/codec.mjs"), "text/javascript"]],
  ["/codec_worker.mjs", [join(root, "src/webgpu/codec_worker.mjs"), "text/javascript"]],
  ["/fixed.wgsl", [join(root, "src/webgpu/fixed.wgsl"), "text/plain"]],
  ["/texel-encoding.wgsl", [join(root, "src/graphics/texel_encoding.wgsl"), "text/plain"]],
  ["/software-raster.wgsl", [join(root, "src/webgpu/software_raster.wgsl"), "text/plain"]],
  ["/software-raster-oracle.wgsl", [join(root, "tests/support/software_raster.wgsl"), "text/plain"]],
  ["/software-output.wgsl", [join(root, "src/webgpu/software_output.wgsl"), "text/plain"]],
  ["/software-output-oracle.wgsl", [join(root, "tests/support/software_output.wgsl"), "text/plain"]],
  ["/normalized-color.wgsl", [join(root, "src/graphics/normalized_color.wgsl"), "text/plain"]],
  ["/software-color.wgsl", [join(root, "src/webgpu/software_color.wgsl"), "text/plain"]],
  ["/software-color-oracle.wgsl", [join(root, "tests/support/software_color.wgsl"), "text/plain"]],
  ["/ordered-vertex.wgsl", [join(root, "src/webgpu/software/draw/ordered_vertex.wgsl"), "text/plain"]],
  ["/ordered-vertex-oracle.wgsl", [join(root, "tests/support/ordered_vertex.wgsl"), "text/plain"]],
  ["/software-fragment-oracle.wgsl", [join(root, "tests/support/software_fragment.wgsl"), "text/plain"]],
  ["/tessellation.mjs", [join(here, "tessellation.mjs"), "text/javascript"]],
  ["/software-raster.mjs", [join(here, "software_raster.mjs"), "text/javascript"]],
  ...["browser_fixture.js", "browser_fixture_bg.wasm"].map((n) => [
    "/generated/" + n,
    [
      join(output, n),
      n.endsWith(".wasm") ? "application/wasm" : "text/javascript",
    ],
  ]),
];
const content = new Map(
  await Promise.all(
    files.map(async ([route, [file, type]]) => [
      route,
      [await readFile(file), type],
    ]),
  ),
);
const hash = createHash("sha256");
for (const [route, [bytes]] of content) hash.update(route).update(bytes);
const build = {
  sha256: hash.digest("hex"),
  revision: execFileSync("git", ["rev-parse", "HEAD"], {
    cwd: root,
    encoding: "utf8",
  }).trim(),
  sourceDirty: !!execFileSync(
    "git",
    [
      "status",
      "--porcelain",
      "--",
      "Cargo.toml",
      "Cargo.lock",
      "src",
      "tests/browser",
    ],
    {
      cwd: root,
      encoding: "utf8",
    },
  ).trim(),
};
const warm = Number(process.env.WARM ?? defaultWarm),
  samples = Number(process.env.SAMPLES ?? defaultSamples),
  sessions = Number(process.env.SESSIONS ?? 3);
const timeout = Number(process.env.BROWSER_TIMEOUT_MS ?? (profile === "corpus" ? 900000 : 240000));
if (
  ![warm, samples, sessions].every(Number.isSafeInteger) ||
  warm < 0 ||
  samples < 1 ||
  sessions < 1
)
  throw Error("invalid measurement counts");
if (!Number.isSafeInteger(timeout) || timeout < 1 || timeout > 0x7fff_ffff)
  throw Error("invalid browser fixture timeout");
const results = [];
for (let i = 0; i < sessions; i++) {
  const { promise, resolve: finish, reject: fail } = Promise.withResolvers();
  const server = createServer(async (req, res) => {
    try {
      const pathname = new URL(req.url, "http://localhost").pathname;
      if (req.method === "POST" && (pathname === "/result" || pathname === "/progress")) {
        const chunks = [];
        for await (const chunk of req) chunks.push(chunk);
        if (pathname === "/progress") {
          console.log(Buffer.concat(chunks).toString("utf8"));
          res.writeHead(204).end();
          return;
        }
        const result = JSON.parse(Buffer.concat(chunks));
        res.writeHead(200).end();
        result.error
          ? fail(Error(JSON.stringify(result)))
          : finish(result.data);
        return;
      }
      if (!content.has(pathname)) {
        res.writeHead(404).end();
        return;
      }
      const [bytes, mime] = content.get(pathname);
      res.writeHead(200, {
        "content-type": mime,
        "Cross-Origin-Opener-Policy": "same-origin",
        "Cross-Origin-Embedder-Policy": "require-corp",
      });
      res.end(bytes);
    } catch (error) {
      res.destroy();
      fail(error);
    }
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const userDataDir = await mkdtemp(join(tmpdir(), "ringdx-webgpu-"));
  const url =
    "http://127.0.0.1:" +
    server.address().port +
    "/?warm=" +
    warm +
    "&samples=" +
    samples +
    "&profile=" +
    encodeURIComponent(profile) +
    "&session=" + i +
    (process.env.DENSE_STRESS === "1" ? "&stress=1" : "");
  const firefox = process.env.FIREFOX;
  const webkit = process.env.WEBKIT_RUNNER;
  const args = webkit
    ? [url]
    : firefox
    ? ["-headless", "-no-remote", "-profile", userDataDir, url]
    : [
      "--headless",
      "--no-first-run",
      "--no-default-browser-check",
      "--disable-background-timer-throttling",
      "--enable-unsafe-webgpu",
      "--user-data-dir=" + userDataDir,
      url,
    ];
  const browser = spawn(webkit || firefox || chrome, args, {
    stdio: ["ignore", "ignore", "pipe"],
  });
  let log = "";
  browser.stderr.on("data", (buf) => {
    log = (log + buf).slice(-65536);
  });
  browser.on("error", fail);
  browser.once("exit", (code) => fail(Error("Browser exited " + code)));
  const timer = setTimeout(
    () => fail(Error("browser fixture timed out")),
    timeout,
  );
  try {
    const data = await promise;
    results.push(data);
    const summary = data.scenarios.map(
      ({
        name,
        ordered,
        present,
        baseline = [],
        ringdx,
        timingFields = data.timingFields,
        hash,
        pixels,
        stats,
        gpu = [[], []],
      }) => {
        function quantiles(values) {
          values.sort((a, b) => a - b);
          return [0.5, 0.95, 0.99].map((q) =>
            Number(values[Math.ceil(q * values.length) - 1].toFixed(3)),
          );
        }
        const timing = (rows) =>
          rows.length === 0
            ? null
            : Object.fromEntries(
                timingFields.map((key, j) => [
                  key,
                  quantiles(rows.map((row) => row[j])),
                ]),
              );
        return {
          name,
          ordered,
          present,
          hash,
          pixels,
          stats,
          baseline: timing(baseline),
          ringdx: timing(ringdx),
          gpu: Object.fromEntries(
            ["baseline", "ringdx"].map((k, j) => [
              k,
              gpu[j].length ? quantiles([...gpu[j]]) : null,
            ]),
          ),
        };
      },
    );
    console.log(
      JSON.stringify({
        session: i + 1,
        browser: data.browser,
        adapter: data.adapter,
        adapterStatus: data.adapterStatus,
        features: data.features,
        limits: data.limits,
        profiles: data.profiles,
        checks: data.checks,
        summary,
      }),
    );
  } catch (error) {
    console.error(log);
    throw error;
  } finally {
    clearTimeout(timer);
    if (browser.pid && browser.exitCode === null && browser.signalCode === null) {
      const stopped = once(browser, "exit");
      browser.kill("SIGTERM");
      await stopped;
    }
    // A Chromium helper can inherit stderr and outlive the browser.
    browser.stderr.destroy();
    server.closeAllConnections();
    await new Promise((ok) => server.close(ok));
    await rm(userDataDir, {
      recursive: true,
      force: true,
      maxRetries: 4,
      retryDelay: 100,
    });
  }
}
const resultPath = process.env.RESULT_PATH || join(output, filename);
await writeFile(
  resultPath,
  JSON.stringify({
    build,
    os: [platform(), release()],
    results,
  }),
);
console.log("Raw samples", resultPath);
