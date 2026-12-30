# Installing Larder

Larder is one executable that serves the web interface, the API and the
files. It needs PostgreSQL and a directory for file contents.

## Requirements
- Linux on x86_64, and a `larder` binary. There are no prebuilt releases
  yet: build one as [BUILDING.md](BUILDING.md) explains. The static build
  (`scripts/release.sh`, D-054) runs on any distribution; the ordinary
  build (`cargo leptos build --release --precompress`, giving
  `target/release/larder`) works on systems with the glibc it was built
  against.
- PostgreSQL 19, reachable from the server.
- A directory for file contents on a disk with room for everything users
  store. Larder writes chunk files there and calls `syncfs` on it (see
  `chunk_sync` below).
- A reverse proxy for HTTPS (Caddy, nginx, …) if users reach Larder over
  the internet.

## 1. Database
As the PostgreSQL superuser:

```sql
CREATE ROLE larder LOGIN PASSWORD 'a long random password';
CREATE DATABASE larder OWNER larder;
```

Larder creates and upgrades its tables itself: pending migrations run every
time it starts. Search uses the `pg_trgm` extension, which comes with
PostgreSQL; it is a trusted extension, so the database's owner (`larder`
above) creates it. If another role owns the database, run
`CREATE EXTENSION pg_trgm;` in it as a superuser first.

## 2. User, directories, binary

```sh
useradd --system --home-dir /var/lib/larder --shell /usr/sbin/nologin larder
install -d -o larder -g larder -m 0700 /var/lib/larder
install -d -m 0755 /etc/larder
install -m 0755 target/x86_64-unknown-linux-musl/release/larder /usr/local/bin/larder
larder --version
```

## 3. Configuration
Copy `larder.example.toml` to `/etc/larder/larder.toml` and set at least:

```toml
listen = "127.0.0.1:3000"
data_dir = "/var/lib/larder"
public_url = "https://files.example.com"   # with https://, cookies are Secure
trust_proxy = true                         # only behind a proxy that sets X-Forwarded-For
```

The database URL holds a password; keep it out of a world-readable file.
Either set `database_url` in `larder.toml` and make the file readable by
`larder` only (`chown root:larder`, `chmod 0640`), or put it in
`/etc/larder/environment` (`chmod 0600`, read by systemd as root):

```sh
LARDER_DATABASE_URL=postgres://larder:PASSWORD@127.0.0.1:5432/larder
```

Every setting can come from a `LARDER_*` environment variable, which wins
over the file; `larder.example.toml` names each one.

`chunk_sync`: `filesystem` (default) flushes the whole filesystem twice
per batch of chunks, which is fastest when `data_dir` is its own volume.
If `data_dir` shares a filesystem with busy work, `per_file` flushes only
Larder's files.

## 4. The first administrator

```sh
sudo -u larder larder --config /etc/larder/larder.toml admin create-user alice --display-name "Alice" --admin
```

If the database URL is in `/etc/larder/environment`, run it with the
service's settings instead:

```sh
systemd-run --pty --uid=larder -p EnvironmentFile=/etc/larder/environment \
    /usr/local/bin/larder --config /etc/larder/larder.toml admin create-user alice --admin
```

The password is asked twice (or read from the first line of standard
input). Administrators add the other users from the web interface
(user menu, Admin).

## 5. Service
Copy `dist/larder.service` to `/etc/systemd/system/larder.service`, then:

```sh
systemctl daemon-reload
systemctl enable --now larder
journalctl -u larder -f      # "listening on http://127.0.0.1:3000"
```

`GET /healthz` answers 200 while the database is reachable, 503 otherwise:
point monitoring at it.

## 6. Reverse proxy
Larder speaks plain HTTP; the proxy adds TLS. It must pass the `Host`
header (or set `public_url`), let large uploads through unbuffered, and,
with `trust_proxy = true`, append the client's address to
`X-Forwarded-For`.

Caddy:

```
files.example.com {
    reverse_proxy 127.0.0.1:3000
}
```

nginx:

```nginx
server {
    listen 443 ssl;
    server_name files.example.com;
    # ssl_certificate ...;

    client_max_body_size 0;          # files are streamed; quotas limit them
    proxy_request_buffering off;     # don't spool uploads to disk first
    proxy_buffering off;             # nor downloads
    proxy_read_timeout 1h;
    proxy_send_timeout 1h;

    location / {
        proxy_pass http://127.0.0.1:3000;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
    }
}
```

## Upgrading
1. Back up (docs/BACKUP.md).
2. Replace `/usr/local/bin/larder` and `systemctl restart larder`.
   Migrations run at start; the log says "database ready" once they have.

Going back to an older binary after a migration is not supported: restore
the backup instead.

## Storage and quotas
Administrators see what the store holds under Admin, Storage, and can set a
quota per user (Admin, Users). Space taken by deleted files comes back
after the trash period (30 days) and history retention (one year by
default, per library), when the hourly maintenance removes chunks nothing
uses any more.
