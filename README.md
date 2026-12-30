# Larder

Larder is a self-hosted server for storing and sharing files, used through
the web browser. It is written in Rust and ships as **one executable**: the
server, the web pages, the browser code and the database migrations are all
inside it. The only other thing it needs is PostgreSQL.

Larder's features and look follow [Seafile](https://www.seafile.com/)'s web
interface. It is a separate program, though: it shares no code with Seafile
and does not work with Seafile's clients, protocols or storage.

![A library in Larder: the folder table with thumbnails, the details panel and the upload panel](docs/screenshots/folder.png)

> **Status:** early (version 0.1.0). Everything below works, but there are
> no prebuilt releases yet. You build it from source, and the storage
> format may still change.

## Features

**Files**
- Libraries and folders, with breadcrumbs, list and grid views, sorting and
  a name filter.
- Upload by drag and drop, including whole folders. Large files are split
  into chunks in the browser, and an interrupted upload resumes where it
  stopped.
- Downloads that can be resumed. Folders download as zip files.
- New folder and new file, rename, move, copy and delete, also for many
  entries at once.
- Previews of images, text, Markdown, PDF, audio and video, with
  thumbnails.
- Search by name across all your libraries, except encrypted ones.
- Favorites.

**History**
- A trash per library, with restore.
- Every earlier version of a file, to download or restore.
- Snapshots: browse a library as it was after any change, download from
  that point, or restore an entry or the whole library.
- How long history is kept is chosen per library.

**Sharing**
- Share libraries with other users, with groups, or with everyone, and
  single folders with users or groups, read-only or read-write.
- Groups, with owners, admins and members.
- Share links for files and folders, with an optional password and expiry,
  and counts of views and downloads. Upload links let anyone add files to
  a folder.
- Share Admin lists everything you have shared.

**Encrypted libraries**
- Files and names are encrypted and decrypted in the browser. The server
  never sees the password or the contents.
- They support uploads, downloads, previews, trash, history and snapshots,
  like ordinary libraries, and sharing with users and groups. Share links
  are not offered for them.

**Accounts and security**
- Accounts are created by administrators.
- Two-factor sign-in with an authenticator app or a security key, with
  recovery codes.
- Wrong passwords are limited per account and per address.
- Pages run only Larder's own scripts: each page's script policy carries a
  fresh one-time code (a "nonce").

**Administration**
- Users, roles, per-user quotas, libraries and storage statistics.
- Space taken by old versions and deleted files is reclaimed automatically.
- A `/healthz` endpoint for monitoring.
- A hardened systemd unit.

**Not supported (yet)**
- Desktop or mobile sync clients, and WebDAV.
- Full-text search inside files.
- Activity feed and notifications; file comments and tags.
- Online editing of documents; wikis.
- Single sign-on (OIDC, LDAP or SAML), and guest invitations.
- S3 storage, and multiple organizations on one server.

## Screenshots

| | |
|---|---|
| ![Sharing a library with a user](docs/screenshots/share.png) | ![An unlocked encrypted library](docs/screenshots/encrypted.png) |
| ![A library's history, by day](docs/screenshots/history.png) | ![The second sign-in step: a code or a security key](docs/screenshots/sign-in.png) |

## Getting started

### Try it locally

You need the build tools from [docs/BUILDING.md](docs/BUILDING.md), and
PostgreSQL 19. A throwaway database in a container is enough to try it:

```sh
podman run -d --name larder-db -p 127.0.0.1:5432:5432 \
    -e POSTGRES_USER=larder -e POSTGRES_PASSWORD=change-me -e POSTGRES_DB=larder \
    docker.io/library/postgres:19
```

You can use `docker` in place of `podman`. Then build Larder, create the
first administrator and start it:

```sh
cargo leptos build --release --precompress
export LARDER_DATABASE_URL=postgres://larder:change-me@127.0.0.1:5432/larder
target/release/larder admin create-user admin --admin   # asks for a password
target/release/larder serve
```

Open <http://127.0.0.1:3000> and sign in. File contents go to `./data`.
The database tables are created on the first start.

### Install on a server

[docs/INSTALL.md](docs/INSTALL.md) covers:
- the database;
- a system user;
- the configuration file;
- the systemd service;
- HTTPS through a reverse proxy (Caddy or nginx);
- upgrades.

[docs/BACKUP.md](docs/BACKUP.md) explains backing up and restoring.

Every setting is documented in [larder.example.toml](larder.example.toml).

## Documentation

| Document | What it covers |
|---|---|
| [docs/INSTALL.md](docs/INSTALL.md) | Installing and running Larder on a server |
| [docs/BACKUP.md](docs/BACKUP.md) | Backups, restores and why their order matters |
| [docs/BUILDING.md](docs/BUILDING.md) | Building from source, development and tests |
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | Components, data model, request flows, performance targets |
| [docs/DECISIONS.md](docs/DECISIONS.md) | Every design decision and why it was made |
| [HISTORY.md](HISTORY.md) | What each step of development added |
| [CONTRIBUTING.md](CONTRIBUTING.md) | How to report problems and send changes |
| [SECURITY.md](SECURITY.md) | How to report a vulnerability |

## How it works, briefly

- **Contents:** file contents are split into chunks (FastCDC), named by
  their BLAKE3 hash, and stored compressed on disk. A chunk is written and
  flushed before any database row refers to it.
- **Folders and versions:** these live in PostgreSQL, so listing, renaming
  or moving a folder of any size is a single query.
- **Pages:** they are rendered on the server with Leptos, then made
  interactive in the browser with WebAssembly. Uploads are chunked and
  hashed in a Web Worker, and encrypted libraries are encrypted there too.

## Contributing

Bug reports and ideas are welcome as issues. Before writing a larger change,
please open an issue first. See [CONTRIBUTING.md](CONTRIBUTING.md).

Larder is developed with Claude (Anthropic's AI model), working under the
maintainer's direction and rules ([AGENTS.md](AGENTS.md)). Each commit
message says how AI was used.

## License

Larder is free software under the GNU General Public License, version 3 only
([LICENSE](LICENSE)).

Seafile is a trademark of its owners. Larder is not affiliated with or
endorsed by Seafile or its developers.
