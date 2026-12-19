import { copyFileSync, existsSync, mkdirSync } from "node:fs";
import { resolve, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const releaseDir = resolve(here, "../../target/release");

const TARGET_MAP = {
  "darwin-arm64": { src: "libbuckseek_napi.dylib", dst: "buckseek.darwin-arm64.node" },
  "darwin-x64": { src: "libbuckseek_napi.dylib", dst: "buckseek.darwin-x64.node" },
  "linux-x64-gnu": { src: "libbuckseek_napi.so", dst: "buckseek.linux-x64-gnu.node" },
  "linux-arm64-gnu": { src: "libbuckseek_napi.so", dst: "buckseek.linux-arm64-gnu.node" },
  "win32-x64-msvc": { src: "buckseek_napi.dll", dst: "buckseek.win32-x64-msvc.node" },
};

function parseFlag(name) {
  const idx = process.argv.indexOf(name);
  return idx !== -1 && idx + 1 < process.argv.length ? process.argv[idx + 1] : null;
}

function detectTargetKey() {
  const explicit = parseFlag("--target");
  if (explicit) {
    if (explicit.includes("aarch64-apple-darwin")) return "darwin-arm64";
    if (explicit.includes("x86_64-apple-darwin")) return "darwin-x64";
    if (explicit.includes("x86_64-unknown-linux-gnu")) return "linux-x64-gnu";
    if (explicit.includes("aarch64-unknown-linux-gnu")) return "linux-arm64-gnu";
    if (explicit.includes("x86_64-pc-windows-msvc")) return "win32-x64-msvc";
    if (TARGET_MAP[explicit]) return explicit;
    throw new Error(`Unsupported target: ${explicit}`);
  }
  const { platform, arch } = process;
  if (platform === "darwin" && arch === "arm64") return "darwin-arm64";
  if (platform === "darwin" && arch === "x64") return "darwin-x64";
  if (platform === "linux" && arch === "x64") return "linux-x64-gnu";
  if (platform === "linux" && arch === "arm64") return "linux-arm64-gnu";
  if (platform === "win32" && arch === "x64") return "win32-x64-msvc";
  throw new Error(`Unsupported host platform/arch: ${platform}-${arch}`);
}

const key = detectTargetKey();
const entry = TARGET_MAP[key];
const triple = parseFlag("--target");
const srcDir =
  triple && existsSync(resolve(here, `../../target/${triple}/release`, entry.src))
    ? resolve(here, `../../target/${triple}/release`)
    : releaseDir;
const srcPath = resolve(srcDir, entry.src);

if (!existsSync(srcPath)) {
  throw new Error(`Compiled buckseek-napi artifact not found: ${srcPath}`);
}

const destDir = parseFlag("--dest") ? resolve(process.cwd(), parseFlag("--dest")) : here;
mkdirSync(destDir, { recursive: true });
const dstPath = resolve(destDir, entry.dst);
copyFileSync(srcPath, dstPath);
console.log(`Staged ${srcPath} -> ${dstPath}`);
