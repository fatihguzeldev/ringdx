import { execFile } from "node:child_process";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
const run = promisify(execFile);

// A new browser process for each independent sample also isolates adapter/device acquisition.
export async function runPresentMatrix() {
  const rows = [];
  let userAgent;
  for (let index = 0; index < 72; index++) {
    const {stdout} = await run(process.execPath, [
      fileURLToPath(new URL("./browser.mjs", import.meta.url)), "--present-benchmark", `--present-case=${index}`,
    ], {timeout: 60000, maxBuffer: 2 * 1024 * 1024});
    const report = JSON.parse(stdout);
    userAgent = report.userAgent;
    rows.push(report.row);
    process.stderr.write(`\r9Ex presentation ${index + 1}/72`);
  }
  process.stderr.write("\n");
  console.log(JSON.stringify({userAgent, rows}, null, 2));
}
