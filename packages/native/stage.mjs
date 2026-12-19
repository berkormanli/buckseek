import { copyFileSync, existsSync } from "node:fs";
import { resolve, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const releaseDir = resolve(here, "../../target/release");

const candidates = [
  { src: "libbuckseek_napi.dylib", dst: "buckseek.darwin-arm64.node" },
  { src: "libbuckseek_napi.so", dst: "buckseek.linux-x64.node" },
  { src: "buckseek_napi.dll", dst: "buckseek.win32-x64.node" },
];

let copied = false;
for (const c of candidates) {
  const srcPath = resolve(releaseDir, c.src);
  if (existsSync(srcPath)) {
    const dstPath = resolve(here, c.dst);
    copyFileSync(srcPath, dstPath);
    console.log(`Staged ${srcPath} -> ${dstPath}`);
    copied = true;
    break;
  }
}

if (!copied) {
  throw new Error(`No compiled buckseek-napi artifact found in ${releaseDir}`);
}
