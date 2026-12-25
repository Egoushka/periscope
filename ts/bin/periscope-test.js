#!/usr/bin/env node
// The `periscope-test` command of the package: it starts the runner from the platform package installed beside it.
import { spawn } from 'node:child_process';
import { platformRunner } from '../dist/binary.js';

const runner = process.env.PERISCOPE_TEST_BIN || platformRunner();
if (!runner) {
  console.error(`periscope-test: no runner for ${process.platform} ${process.arch}: @periscope/test-${process.platform}-${process.arch} is not installed. Set PERISCOPE_TEST_BIN to a runner you built.`);
  process.exit(1);
}
const child = spawn(runner, process.argv.slice(2), { stdio: 'inherit' });
const signals = ['SIGINT', 'SIGTERM', 'SIGHUP'];
for (const signal of signals) process.on(signal, () => child.kill(signal));
child.on('error', (e) => {
  console.error(`periscope-test: ${runner}: ${e.message}`);
  process.exit(1);
});
child.on('exit', (code, signal) => {
  if (!signal) process.exit(code);
  // End the way the runner ended, so the caller sees the signal.
  for (const s of signals) process.removeAllListeners(s);
  process.kill(process.pid, signal);
});
