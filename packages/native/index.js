const { createRequire } = require("node:module");
const path = require("node:path");
const fs = require("node:fs");

const candidates = [
  "buckseek.darwin-arm64.node",
  "buckseek.darwin-x64.node",
  "buckseek.linux-x64.node",
  "buckseek.linux-arm64.node",
  "buckseek.win32-x64.node",
];

let nativeBinding = null;
for (const file of candidates) {
  const full = path.join(__dirname, file);
  if (fs.existsSync(full)) {
    nativeBinding = require(full);
    break;
  }
}

if (!nativeBinding) {
  throw new Error(
    "Buckseek native addon not found. Run `pnpm --filter @buckseek/native build` first."
  );
}

module.exports = nativeBinding;
