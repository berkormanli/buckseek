const path = require("node:path");
const fs = require("node:fs");

function detectTarget() {
  const { platform, arch } = process;
  if (platform === "darwin" && arch === "arm64") {
    return { pkg: "@buckseek/native-darwin-arm64", file: "buckseek.darwin-arm64.node" };
  }
  if (platform === "darwin" && arch === "x64") {
    return { pkg: "@buckseek/native-darwin-x64", file: "buckseek.darwin-x64.node" };
  }
  if (platform === "linux" && arch === "x64") {
    return { pkg: "@buckseek/native-linux-x64-gnu", file: "buckseek.linux-x64-gnu.node" };
  }
  if (platform === "linux" && arch === "arm64") {
    return { pkg: "@buckseek/native-linux-arm64-gnu", file: "buckseek.linux-arm64-gnu.node" };
  }
  if (platform === "win32" && arch === "x64") {
    return { pkg: "@buckseek/native-win32-x64-msvc", file: "buckseek.win32-x64-msvc.node" };
  }
  return null;
}

let nativeBinding = null;
const target = detectTarget();

// 1. Prefer a locally staged .node binary (workspace builds & tests).
const localCandidates = [
  ...(target ? [target.file] : []),
  "buckseek.darwin-arm64.node",
  "buckseek.darwin-x64.node",
  "buckseek.linux-x64-gnu.node",
  "buckseek.linux-x64.node",
  "buckseek.linux-arm64-gnu.node",
  "buckseek.linux-arm64.node",
  "buckseek.win32-x64-msvc.node",
  "buckseek.win32-x64.node",
];

for (const file of localCandidates) {
  const full = path.join(__dirname, file);
  if (fs.existsSync(full)) {
    nativeBinding = require(full);
    break;
  }
}

// 2. Fall back to the prebuilt per-platform optionalDependency package.
if (!nativeBinding && target) {
  try {
    nativeBinding = require(target.pkg);
  } catch {
    // Let the caller fall back to @buckseek/wasm or surface the error below.
  }
}

if (!nativeBinding) {
  throw new Error(
    `Buckseek native addon not found for ${process.platform}-${process.arch}. ` +
      "Install prebuilt @buckseek/native or run `pnpm --filter @buckseek/native build`."
  );
}

module.exports = nativeBinding;
