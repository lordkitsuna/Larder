# Larder architecture

Status: planned (step 0). Update each section as it is built; mark what is
planned and what exists.

## Components
```
browser ──HTTP──▶ larder (one binary)
  │                ├─ Axum router
  │                │   ├─ Leptos SSR pages + server functions   (larder-app, ssr)
  │                │   ├─ /api/v1 JSON: uploads, downloads, links (larder-server)
  │                │   └─ embedded assets: WASM, JS glue, CSS, icons
  │                ├─ larder-db ──▶ PostgreSQL 19 (metadata, users, shares, sessions)
  │                └─ larder-store ──▶ <data>/chunks (file contents)
  └─ WASM: hydration (larder-app, hydrate) + upload worker (larder-wasm, larder-chunk)
     + encrypted libraries' keys and sealing (larder-crypto, D-039)
```

## Data model (Postgres; see D-003 to D-007)
- `users`, `sessions`, `groups`, `group_members`.
- `libraries` (owner, name, head_seq, root_node_id, deleted_at, `encrypted`;
  quota bookkeeping in phase 11); `library_keys` holds an encrypted library's
  salt, Argon2id costs, wrapped key and key fingerprint (D-039); entries there
  are named by keyed name hashes, and `sealed_names` maps each hash to its
  sealed name (D-040). Deleting sets `deleted_at`; a purge
  removes the rows later.
- `library_changes` (library_id, seq, author, time, description): the history list.
- `node_ids`: a sequence giving each file or folder a stable id (no table, D-015).
- `entries` (node_id, parent_node_id, name, kind, file_version_id, valid_from):
  the live tree only. `entry_history` (same columns plus valid_to): append-only;
  together they give the tree at any seq (D-003).
- `chunks` (id, size), `library_chunks` (library_id, chunk_id: what a library may
  use without uploading, D-017).
- `file_versions` (id, size, mtime, content id = BLAKE3 over the chunk list).
- `file_version_chunks` (file_version_id, index, offset, chunk_id, length): ordered;
  `offset` makes a byte-range read an index lookup.
- `chunks` (id, size, created_at): what exists in the store, for the GC sweep.
- Chunk files: `<data_dir>/chunks/<2 hex>/<64 hex>`, written in batches through
  `<data_dir>/tmp` (D-013).
- `shares` (library or folder → user/group, permission), `share_links`
  (token, path, password hash, expiry, kind = download/upload).

## Request flows
- **Browse:** SSR page queries `entries` for one folder (`parent_node_id = ?`),
  renders the table, then hydrates.
- **Upload (browser):** worker chunks + hashes → `POST need` (list of chunk ids) →
  `PUT` missing chunks (parallel, each durable on arrival) → `POST commit` (path,
  ordered chunk list) → one transaction: new `file_versions` row, move the old
  entry row to `entry_history`, write the new one, bump `head_seq`.
- **Download:** look up the version's chunk rows, stream chunks in order; Range
  requests start at the chunk found by `offset`.
- **History / snapshot:** the listing query over `entries` and `entry_history`
  with a seq bound.

## Performance targets (owner's machine; baseline numbers in D-013, end to end in D-051)
- Large-file upload and download over loopback: limited by disk, not by CPU.
  BLAKE3 + FastCDC: measured 2.0 GiB/s on one core (target > 1 GB/s, met).
- Chunk store, large file: at least 80 % of a plain file write + fsync on the same
  disk (now 58 %), and 80 % of a plain cold read (now 57 %).
- Chunk store, small files: at least 2,000 files/s for 16 KiB files in batches
  (now 2,429 on NVMe).
- Listing a 10,000-entry folder: server time under 50 ms.
- Rename or move of a folder of any size: one constant-time transaction.
- 10,000 small files uploaded in one batch: no per-file fsync of metadata beyond
  the chunk itself and one transaction per batch.
