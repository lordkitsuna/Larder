// Upload worker (D-018): chunks and hashes files with the WASM bundle, asks
// the server which chunks it lacks, PUTs those straight from the File (no copy
// in memory), then commits the file. Up to JOBS files are handled at once,
// started in the order they arrive: small files then commit together on the
// server (D-052).
//
// Messages in:  {id, library, folder, path, file, key}
//   folder: path of a folder to create first (with its parents), or null;
//           jobs naming the same folder share one request
//   path:   path of the file in the library; null for a folder-only job
//   key:    an encrypted library's key (64 hex digits), or null: then each
//           chunk is sealed here and the sealed bytes are sent (D-041)
// Messages out: {id, kind: "progress", done, total}
//               {id, kind: "done", size, sent}   (sent: bytes PUT)
//               {id, kind: "error", message, space}  (space: out of quota)

import init, { SealingChunker, UploadChunker } from "/pkg/larder.js";

const ready = init({ module_or_path: "/pkg/larder.wasm" });

// Bytes read from the file per step of hashing.
const SLICE = 8 << 20;
// Chunks asked about in one /chunks/needed request (about 64 MiB of file),
// so sending starts soon after hashing does.
const BATCH = 16;
// Chunk PUTs in flight at once.
const PARALLEL = 4;
// Files uploaded at once.
const JOBS = 4;
// Attempts for a request that fails on the network or with a server error.
const ATTEMPTS = 4;

const queue = [];
let running = 0;
// Folders asked for while the queue runs, by library and path: the
// request's promise, which every job needing the folder awaits before it
// commits (jobs run at once). Forgotten when the queue empties, and for a
// job that fails, so a retry asks again.
const folders = new Map();

self.onmessage = (event) => {
  queue.push(event.data);
  if (running < JOBS) {
    run();
  }
};

// Takes jobs from the queue until it is empty; JOBS of these run at most.
async function run() {
  running++;
  await ready;
  while (queue.length > 0) {
    const job = queue.shift();
    try {
      const { size, sent } = await upload(job);
      self.postMessage({ id: job.id, kind: "done", size, sent });
    } catch (error) {
      if (job.folder) {
        folders.delete(folderKey(job));
      }
      self.postMessage({
        id: job.id,
        kind: "error",
        message: error.message || String(error),
        space: error.space === true,
      });
    }
  }
  running--;
  if (running === 0) {
    folders.clear();
  }
}

function folderKey(job) {
  return `${job.library}\n${job.folder}`;
}

// Makes the job's folder, or waits for the request another job made.
function ensureFolder(job, base) {
  const key = folderKey(job);
  let made = folders.get(key);
  if (!made) {
    made = request("POST", `${base}/folders`, json({ path: job.folder }));
    folders.set(key, made);
  }
  return made;
}

async function upload(job) {
  const base = `/api/v1/libraries/${encodeURIComponent(job.library)}`;
  if (job.folder) {
    await ensureFolder(job, base);
  }
  if (job.path === null) {
    return { size: 0, sent: 0 };
  }
  const file = job.file;
  const total = file.size;
  let done = 0;
  let sent = 0;
  const progress = (bytes) => {
    done += bytes;
    self.postMessage({ id: job.id, kind: "progress", done, total });
  };
  progress(0);

  const chunker = job.key ? new SealingChunker(hexBytes(job.key)) : new UploadChunker();
  const ids = [];
  // Chunks found but not yet asked about: {id, offset, length, sealed}
  // (`sealed`: the bytes to send, for encrypted libraries).
  let pending = [];
  // Chunks of this file already sent or being sent, to send repeats once.
  const scheduled = new Set();
  const inFlight = new Set();
  let failure = null;
  let offset = 0;

  const collect = () => {
    const found = chunker.take_ids();
    const lengths = chunker.take_lengths();
    for (let i = 0; i < found.length; i++) {
      ids.push(found[i]);
      const sealed = job.key ? chunker.take_sealed() : null;
      pending.push({ id: found[i], offset, length: lengths[i], sealed });
      offset += lengths[i];
    }
  };
  const put = (chunk) => {
    const body = chunk.sealed ?? file.slice(chunk.offset, chunk.offset + chunk.length);
    const task = request("PUT", `${base}/chunks/${chunk.id}`, {
      body,
      headers: { "Content-Type": "application/octet-stream" },
    })
      .then(() => {
        sent += chunk.length;
        progress(chunk.length);
      })
      .catch((error) => {
        failure ??= error;
      })
      .finally(() => inFlight.delete(task));
    inFlight.add(task);
  };
  const flush = async () => {
    if (pending.length === 0) {
      return;
    }
    const batch = pending;
    pending = [];
    const answer = await request(
      "POST",
      `${base}/chunks/needed`,
      json({ chunks: batch.map((chunk) => chunk.id) }),
    );
    const needed = new Set((await answer.json()).needed);
    for (const chunk of batch) {
      if (!needed.has(chunk.id) || scheduled.has(chunk.id)) {
        progress(chunk.length);
        continue;
      }
      scheduled.add(chunk.id);
      while (inFlight.size >= PARALLEL) {
        await Promise.race(inFlight);
      }
      if (failure) {
        throw failure;
      }
      put(chunk);
    }
  };

  for (let start = 0; start < total; start += SLICE) {
    const piece = await file.slice(start, start + SLICE).arrayBuffer();
    chunker.push(new Uint8Array(piece));
    collect();
    if (pending.length >= BATCH) {
      await flush();
    }
  }
  chunker.finish();
  collect();
  chunker.free();
  await flush();
  await Promise.all(inFlight);
  if (failure) {
    throw failure;
  }

  const answer = await request("POST", `${base}/files`, json({ path: job.path, chunks: ids }));
  return { size: (await answer.json()).size, sent };
}

function hexBytes(hex) {
  const bytes = new Uint8Array(hex.length / 2);
  for (let i = 0; i < bytes.length; i++) {
    bytes[i] = parseInt(hex.slice(2 * i, 2 * i + 2), 16);
  }
  return bytes;
}

function json(value) {
  return { body: JSON.stringify(value), headers: { "Content-Type": "application/json" } };
}

// Sends a request, retrying network failures and server errors; throws an
// Error with the server's message for anything else that is not 2xx.
async function request(method, url, options) {
  for (let attempt = 1; ; attempt++) {
    let response;
    try {
      response = await fetch(url, { method, credentials: "same-origin", ...options });
    } catch (error) {
      if (attempt >= ATTEMPTS) {
        throw new Error("The server cannot be reached.");
      }
      await sleep(attempt);
      continue;
    }
    if (response.ok) {
      return response;
    }
    // 507: the owner's quota is used up (D-059); trying again won't help.
    if (response.status >= 500 && response.status !== 507 && attempt < ATTEMPTS) {
      await sleep(attempt);
      continue;
    }
    if (response.status === 401) {
      throw new Error("Your session has ended; log in again.");
    }
    let message = `The server answered ${response.status}.`;
    try {
      const text = (await response.json()).error;
      message = text.charAt(0).toUpperCase() + text.slice(1) + ".";
    } catch {
      // Not our JSON error: keep the status.
    }
    const error = new Error(message);
    error.space = response.status === 507;
    throw error;
  }
}

function sleep(attempt) {
  return new Promise((resolve) => setTimeout(resolve, 500 * 2 ** attempt));
}
