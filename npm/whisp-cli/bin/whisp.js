#!/usr/bin/env node
// Runs the native whisp binary that npm installed for this computer.
"use strict";
const { spawn } = require("child_process");
const fs = require("fs");

// The names are made in npm/make-platform-package.sh.
const pkg = `${process.platform === "win32" ? "@twok211/" : ""}whisp-cli-${process.platform}-${process.arch}`;
let bin;
try {
  bin = require.resolve(`${pkg}/bin/whisp${process.platform === "win32" ? ".exe" : ""}`);
} catch {
  const built = ["darwin-arm64", "darwin-x64", "linux-x64", "win32-x64"].includes(`${process.platform}-${process.arch}`);
  const hint = built
    ? `The package ${pkg} is missing. Reinstall without --omit=optional or --no-optional:\n  npm install -g whisp-cli`
    : `there is no whisp for ${process.platform}-${process.arch}: it runs on macOS, and on Linux and Windows with an Intel or AMD processor.`;
  console.error(`whisp: ${hint}`);
  process.exit(1);
}

// Some npm versions unpack the binary without its executable bit (whisp-cli 0.3.1 shipped that
// way), which makes the spawn fail with EACCES. Put the bit back if it is missing.
try {
  fs.accessSync(bin, fs.constants.X_OK);
} catch {
  try {
    fs.chmodSync(bin, 0o755);
  } catch (err) {
    console.error(`whisp: ${bin} is not executable and could not be fixed (${err.code || err.message}). Run:\n  chmod +x "${bin}"`);
    process.exit(1);
  }
}

const child = spawn(bin, process.argv.slice(2), { stdio: "inherit" });
// The terminal sends Ctrl+C to whisp too; let whisp decide how to stop.
for (const sig of ["SIGINT", "SIGTERM", "SIGHUP"]) {
  process.on(sig, () => {
    if (sig !== "SIGINT") child.kill(sig);
  });
}
child.on("error", (err) => {
  console.error(`whisp: could not start ${bin}: ${err.message}`);
  process.exit(1);
});
child.on("exit", (code, signal) => {
  process.exit(signal ? 128 + (require("os").constants.signals[signal] || 1) : code ?? 1);
});
