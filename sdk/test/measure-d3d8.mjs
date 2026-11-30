import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { arch, platform, release } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root=fileURLToPath(new URL("../..",import.meta.url));
const baseline=process.argv[3]&&resolve(process.argv[3]);
const builds=baseline?[["baseline",baseline],["candidate",root]]:[["candidate",root]];
const git=(cwd,...args)=>execFileSync("git",args,{cwd,encoding:"utf8"}).trim();
const sha=git(root,"rev-parse","HEAD");
const output=resolve(process.argv[2]||join(root,"target","benchmarks",sha+"-d3d8.json"));
const hash=path=>createHash("sha256").update(readFileSync(path)).digest("hex");
const metadata=builds.map(([name,path])=>({name,revision:git(path,"rev-parse","HEAD"),
  packageHash:hash(join(path,"sdk/pkg/ringdx_bg.wasm")),traceHash:hash(join(path,"sdk/test/d3d8-benchmark.mjs"))}));
if(baseline && metadata[0].traceHash!==metadata[1].traceHash)throw new Error("Both builds need the same benchmark trace");
const results={host:{os:platform(),release:release(),arch:arch()},builds:metadata,sessions:[]};
mkdirSync(dirname(output),{recursive:true});
for(let i=0;i<3;i++)for(const [build,path] of builds){
  const raw=execFileSync(process.execPath,[join(path,"sdk/test/browser.mjs"),"--d3d8-benchmark"],{
    cwd:path,encoding:"utf8",maxBuffer:16*1024*1024,timeout:900000});
  results.sessions.push({index:i+1,build,...JSON.parse(raw)});
  writeFileSync(output,JSON.stringify(results));
  console.log(`D3D8 ${build} session ${i+1}/3 saved to ${output}`);
}
