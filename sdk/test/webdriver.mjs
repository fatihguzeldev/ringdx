// Example: node test/webdriver.mjs http://127.0.0.1:4444 Safari --shaders
import assert from "node:assert/strict";
import { once } from "node:events";
import { server } from "./fixture-server.mjs";

const [endpoint, browserName, option] = process.argv.slice(2);
assert(endpoint && browserName, "pass the local WebDriver endpoint and browser name");
const options = ["shaders", "d3d8-benchmark", "d3d9-benchmark", "present-benchmark"];
const suite = option?.replace(/^--/, "");
assert(!suite || options.includes(suite), "unknown fixture suite");

async function command(method, path, body) {
  const response = await fetch(new URL(path, endpoint), { method,
    headers: { "Content-Type": "application/json" }, body: body && JSON.stringify(body) });
  const { value } = await response.json();
  if (!response.ok) throw new Error(value.message);
  return value;
}

let session;
try {
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const created = await command("POST", "/session", { capabilities: { alwaysMatch: { browserName } } });
  session = "/session/" + created.sessionId;
  await command("POST", session + "/timeouts", { script: suite?.endsWith("benchmark") ? 900_000 : 120_000 });
  const url = new URL("http://127.0.0.1:" + server.address().port + "/sdk/test/browser.html");
  if (suite) url.search = suite;
  await command("POST", session + "/url", { url: url.href });
  const result = await command("POST", session + "/execute/async", {
    script: "const done=arguments[arguments.length-1]; function poll(){ if (globalThis.result) globalThis.result.then(done, e => done({ok:false, details:String(e)})); else setTimeout(poll, 10); } poll();",
    args: [],
  });
  assert(result.ok, result.details);
  console.log(created.capabilities.browserName, created.capabilities.browserVersion);
  console.log(result.details);
} finally {
  if (session) await command("DELETE", session);
  server.close();
}
