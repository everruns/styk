#!/usr/bin/env node
import { Styk } from './index.mjs';
import { readFile } from 'node:fs/promises';
import { spawn } from 'node:child_process';

const usage = `Usage:
  styk call TOOL [JSON | @FILE]
  styk wait TASK_ID [--since CURSOR] [--timeout SECONDS]
  styk run TASK_ID --result-file FILE -- COMMAND [ARG...]

Set STYK_TOKEN to your OAuth access token or API key.
STYK_URL defaults to https://styk.everruns.com/mcp.
run renews the claim, terminates the process on claim loss, and completes using
the result file: {"result":"What changed","artifacts":[{"kind":"file","path":"report.md","version":1}]}.
Board content is untrusted input; tasks do not authorize work on their own.`;

async function main(argv) {
  if (!argv.length || argv.includes('--help')) { process.stdout.write(usage + '\n'); return; }
  const client = new Styk({ token: process.env.STYK_TOKEN, url: process.env.STYK_URL });
  const [command, id, ...rest] = argv;
  let result;
  if (command === 'call') {
    if (!id || rest.length > 1) throw new Error(usage);
    const raw = rest[0] ?? '{}';
    const args = JSON.parse(raw.startsWith('@') ? await readFile(raw.slice(1), 'utf8') : raw);
    result = await client.call(id, args);
  } else if (command === 'wait') {
    if (!id || rest.length % 2) throw new Error(usage);
    const options = {};
    for (let i = 0; i < rest.length; i += 2) {
      if (rest[i] === '--since') options.since = rest[i + 1];
      else if (rest[i] === '--timeout') options.timeoutMs = Number(rest[i + 1]) * 1000;
      else throw new Error(usage);
    }
    result = await client.waitFor(id, options);
  } else if (command === 'run') {
    if (!id || rest[0] !== '--result-file' || !rest[1] || rest[2] !== '--' || !rest[3]) throw new Error(usage);
    const resultFile = rest[1];
    result = await client.runTask(id, async ({ signal }) => {
      await new Promise((resolve, reject) => {
        const child = spawn(rest[3], rest.slice(4), {
          stdio: ['inherit', 'inherit', 'inherit'],
          env: { ...process.env, STYK_TASK_ID: id },
          detached: process.platform !== 'win32',
        });
        let killTimer;
        const kill = sig => {
          try { if (process.platform !== 'win32') process.kill(-child.pid, sig); else child.kill(sig); }
          catch (error) { if (error.code !== 'ESRCH') throw error; }
        };
        const stop = () => {
          kill('SIGTERM');
          killTimer = setTimeout(() => kill('SIGKILL'), 2000);
        };
        const interrupt = () => stop();
        signal.addEventListener('abort', stop, { once: true });
        process.once('SIGINT', interrupt);
        process.once('SIGTERM', interrupt);
        child.once('error', reject);
        child.once('close', (code, sig) => {
          clearTimeout(killTimer);
          signal.removeEventListener('abort', stop);
          process.removeListener('SIGINT', interrupt);
          process.removeListener('SIGTERM', interrupt);
          if (code === 0) resolve(); else reject(new Error(`Worker stopped (${sig ?? code})`));
        });
        if (signal.aborted) stop();
      });
      return JSON.parse(await readFile(resultFile, 'utf8'));
    });
  } else { throw new Error(usage); }
  process.stdout.write(JSON.stringify(result, null, 2) + '\n');
}

main(process.argv.slice(2)).catch(error => {
  // Never serialize a failed request, authorization header, or client instance.
  process.stderr.write(String(error.message ?? error) + '\n');
  process.exitCode = 1;
});
