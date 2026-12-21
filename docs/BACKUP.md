# Backing up and restoring Larder

A Larder installation is two things: the PostgreSQL database (users,
libraries, folders, versions, shares, which chunks make each file) and the
chunk directory, `data_dir/chunks` (file contents, one file per chunk,
named by its hash). Back up both. `data_dir/thumbnails` is a cache and can
be left out; `data_dir/tmp` holds only uploads in progress.

## Backing up
Order matters: **dump the database first, then copy the chunks.**

```sh
pg_dump --format=custom --file=larder-$(date +%F).dump \
    "postgres://larder:PASSWORD@127.0.0.1:5432/larder"
rsync -a --delete /var/lib/larder/chunks/ /backup/larder/chunks/
```

Why this order works while Larder runs: a file's chunks are written before
its database row, and chunks are only ever added under a name or removed,
never changed. So the chunks copied afterwards include every chunk the dump
names, unless maintenance removed one in between. Maintenance (hourly)
removes only chunks nothing uses: of versions it prunes from history or the
trash, or of libraries deleted more than 30 days ago. Current files are
never affected; at worst a version being pruned that very hour lacks its
contents in the backup. For a backup with no such window, stop Larder
(`systemctl stop larder`) for the two commands.

`rsync` copies only new chunk files, so later backups are quick. Keep
older dumps: the chunk copy with `--delete` matches only the newest dump.
Without `--delete` the copy keeps every chunk ever stored, which suits
every dump at the cost of space.

Encrypted libraries need nothing more: their keys are stored in the
database wrapped by the library password, and their chunks are sealed.

## Restoring
1. Install Larder as in docs/INSTALL.md, but don't start it yet.
2. Create an empty database and load the dump:

   ```sh
   createdb -O larder larder
   pg_restore --no-owner --role=larder --dbname=larder larder-2026-12-21.dump
   ```

3. Put the chunks back:

   ```sh
   install -d -o larder -g larder -m 0700 /var/lib/larder
   rsync -a /backup/larder/chunks/ /var/lib/larder/chunks/
   chown -R larder:larder /var/lib/larder
   ```

4. Start Larder (`systemctl start larder`). If the binary is newer than the
   backup, its migrations run first.

Thumbnails are made again as pages ask for them.
