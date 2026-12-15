#!/usr/bin/env node
// Runs the native whisp binary that npm installed for this Mac's chip.
"use strict";
const { spawn } = require("child_process");

const pkg = `whisp-cli-${process.platform}-${process.arch}`;
let bin;
try {
  bin = require.resolve(`${pkg}/bin/whisp`);
} catch {
  const hint =
    process.platform === "darwin"
      ? `The package ${pkg} is missing. Reinstall without --omit=optional or --no-optional:\n  npm install -g whisp-cli`
      : `whisp runs on macOS only (this is ${process.platform}-${process.arch}).`;
  console.error(`whisp: ${hint}`);
  process.exit(1);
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
