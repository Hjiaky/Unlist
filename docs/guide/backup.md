# Backup and restore

A backup is one file that holds everything Unlist knows. You can restore it into an empty Unlist on the same or another computer, app or server. Unlist keeps running while a backup is made.

Unlist never reminds you to back up. It only shows the date of the last backup on the backup page. Make one before every [update](install.md#updates) and before you delete anything big.

## What a backup contains, and what it does not

**Contains** (in one `.tar.gz` file):

- A copy of the database: Subjects, consent records, Cases, drafts, replies, discoveries, overrides, settings.
- The stored replies and evidence files.
- Your own letter templates, if you wrote any (`mail_templates/<language>/<kind>.txt` in the data folder).
- A list of the files with a checksum for each. Restore checks them.

**Does not contain:**

- **The encryption key.** This is on purpose. A stolen backup then cannot reveal the stored mailbox and language-model passwords. Keep the key in a separate place. See [the key](install.md#the-key).
- **Logins.** A backup holds no working login, only a scrambled form of a server's password, from which the password cannot simply be read.
- Earlier backups, and temporary files.

The backup holds the household's data and replies **in readable form**. Treat it like the data itself.

## Make a backup

**In Unlist:** open **Settings → Backup** and press **Download backup**. The app saves the file to your Downloads folder; a browser does what it does with downloads. That file is the only copy: Unlist does not keep one.

**On the command line:**

```sh
unlist backup
```

In a container, in the folder with `compose.yaml`:

```sh
docker compose exec --user unlist unlist unlist backup
```

It writes into the `backups` folder inside the [data folder](install.md#where-your-data-is) and prints the path. In a container that is `./data/backups/`, and you may need `sudo` to copy the file.

In a Windows terminal, write `.\unlist-cli` instead of `unlist`: `Unlist.exe` has a window and prints nothing.

## Keep backups safe

- **Store them encrypted and private**, for example on an encrypted disk. Not in a shared folder or an unencrypted cloud drive.
- **Keep the key apart**, for example in a password manager.
- **Copy them off the computer.** A backup that sits only in the data folder is lost together with the disk.
- Delete old backups you no longer need.
- **Deleting a Subject does not reach into backups by itself.** The delete page lists the backups in the `backups` folder that still contain the Subject and offers to delete them. Copies you keep elsewhere are yours to delete.

## Restore

Restore **only works into an empty Unlist**: no account, no Subject, no stored files, no letter templates of your own. If it finds data, it refuses and writes nothing. That keeps two households from being mixed.

You need the backup file, and your saved copy of the key if stored passwords should keep working. Put the key where [this computer keeps it](install.md#where-your-data-is) before the first start, or before the restore.

After a restore, the **language model and scheduled re-scans are switched off**, and Unlist tells you. Check their settings and switch them on again if you want them. This way a backup that somebody else gave you cannot start sending things on its own.

**In the app.** On a new, empty Unlist, open **Settings → Backup**, choose the file under **Restore a backup** and press **Restore**.

**On a server, on the command line.** Stop the server first.

```sh
unlist restore /path/to/unlist-backup-<date>.tar.gz
```

**In a container.** The container sees only the `data` and `key` folders, so put the files there. Both must be empty or missing: move old ones away first.

```sh
docker compose down
mkdir -p data/backups key
cp /path/to/unlist-backup-<date>.tar.gz data/backups/
cp /path/to/your-saved-unlist.key key/unlist.key      # skip this if you have lost the key
docker compose run --rm unlist restore /data/backups/unlist-backup-<date>.tar.gz
docker compose up -d
```

Note that `run` takes `restore` directly after the service name `unlist`, unlike `exec`.

Then open Unlist. A server restored from an app backup has no account yet: create it at the address in the log. A backup of a server brings its account along.

Backups from the never released test version that was written in Python cannot be restored.

### Test a restore

A backup you have never restored is a hope. To test it without touching your real data, restore it into two folders of their own (Linux or macOS):

```sh
UNLIST_DATA_DIR=/tmp/unlist-test/data UNLIST_KEY_FILE=/tmp/unlist-test/key unlist restore /path/to/unlist-backup-<date>.tar.gz
```

To look at it, start `UNLIST_DATA_DIR=/tmp/unlist-test/data UNLIST_KEY_FILE=/tmp/unlist-test/key unlist` (or `... unlist serve` with another `UNLIST_PORT`). Check the Subjects, their Cases and one reply. Then delete `/tmp/unlist-test`: it holds a full copy of your data.

## Without the key

If you restore without the original key, **everything comes back except the stored passwords**. Unlist says so after the restore. Enter the mailbox app passwords and the language-model key again. If you only import mail files, losing the key costs nothing.

Without a saved key, a new one is made. Copy that one somewhere safe.
