#!/usr/bin/env node
// SPDX-License-Identifier: MPL-2.0
import { spawn } from 'node:child_process';
import { accessSync, constants } from 'node:fs';
import { createRequire } from 'node:module';
import { dirname, join } from 'node:path';

const require = createRequire(import.meta.url);
const { name, version, optionalDependencies } = require('../package.json');
const platform = `${process.platform}-${process.arch}`;
const alias = `${name}-${platform}`;

function fail(message) {
  console.error(`robio: ${message}`);
  process.exit(1);
}

if (process.platform === 'win32') {
  fail(`Use a supported Linux distribution in WSL and install ${name} with npm inside WSL.`);
}
if (!(alias in optionalDependencies)) {
  fail(`No prebuilt Robio for ${platform}. Supported platforms are macOS and Linux on x64 and arm64.`);
}
if (process.platform === 'linux') {
  const glibc = process.report.getReport().header.glibcVersionRuntime;
  const [major, minor] = glibc?.split('.').map(Number) ?? [0, 0];
  if (major < 2 || (major === 2 && minor < 35)) {
    fail('The prebuilt Linux binaries require glibc 2.35 or later.');
  }
}

let binary;
try {
  binary = join(dirname(require.resolve(`${alias}/package.json`)), 'robio');
  accessSync(binary, constants.X_OK);
} catch (error) {
  fail(`Could not find an executable Robio binary for ${platform} (${error.code}). Reinstall with npm install -g --include=optional ${name}@${version}.`);
}

const args = process.argv.slice(2);
if (typeof process.execve === 'function') {
  // Ignored signals survive execve. A handler restores the default disposition on exec.
  process.on('SIGXFSZ', () => {});
  process.execve(binary, [binary, ...args], process.env);
}

// Older Node versions run the CLI as a child with the same terminal streams.
const child = spawn(binary, args, { stdio: 'inherit' });
child.once('error', (error) => fail(error.message));
const signals = ['SIGINT', 'SIGTERM', 'SIGHUP'];
const forwarding = signals.map((signal) => () => child.kill(signal));
for (const [index, signal] of signals.entries()) {
  process.on(signal, forwarding[index]);
}
child.once('exit', (code, signal) => {
  for (const [index, forwarded] of signals.entries()) {
    process.removeListener(forwarded, forwarding[index]);
  }
  if (signal) {
    process.kill(process.pid, signal);
  } else {
    process.exitCode = code;
  }
});
