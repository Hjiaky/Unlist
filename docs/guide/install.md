# Install and run Unlist

Unlist can be used in two ways:

- **The app**: one program with its own window. The simplest way. It works while it is open: deadlines and re-checks are caught up when you start it.
- **The server**: Unlist runs on one computer all the time, and every device in your home network opens it in a browser. Choose it to have replies fetched while nobody is there, to use a phone, or to avoid the parts of Windows and macOS that are not free software.

Both keep their data in the same format, so you can [move from the app to a server](#move-from-the-app-to-a-server) later.

There is no release yet. Until there is one, [build Unlist yourself](../../README.md#build-it-yourself) or use the container, which builds itself.

## The app

### Download

From the project's [releases page](https://github.com/Hjiaky/Unlist/releases), once the first release is out, take the file for your computer, and the file `SHA256SUMS`:

| Computer | File |
|---|---|
| Windows (64-bit Intel or AMD) | `unlist-<version>-windows-x86_64.zip` |
| Mac with an Apple processor | `unlist-<version>-macos-arm64.zip` |
| Debian, Ubuntu 22.04 or newer and their relatives | `unlist_<version>_amd64.deb` |
| Other Linux | `unlist-<version>-linux-x86_64.tar.gz` |

For an older Mac with an Intel processor there is no download. Build Unlist yourself there, or use a server.

### Check the download

A **checksum** is a short number worked out from a file. If yours equals the one in `SHA256SUMS`, the file arrived unchanged. It does not prove who made the file: take both only from the releases page.

Windows (PowerShell, in the folder with the download):

```powershell
Get-FileHash .\unlist-<version>-windows-x86_64.zip
```

macOS (Terminal):

```sh
shasum -a 256 unlist-<version>-macos-arm64.zip
```

Compare the result with the line for that file in `SHA256SUMS`. Capital and small letters count as the same.

Linux (this compares for you, and prints `OK`):

```sh
sha256sum -c SHA256SUMS --ignore-missing
```

### Open it the first time

Unlist is **not signed**. A signature is a paid certificate that tells Windows and macOS who made a program. The project has decided not to buy one. So both systems warn you, although nothing was found to be wrong: they only say that they do not know who made it.

**Windows.** Unpack the zip and open `Unlist.exe`. If "Windows protected your PC" appears, press **More info**, then **Run anyway**.

Windows needs Microsoft's **WebView2** to show the window. It is part of Windows 11 and nearly all Windows 10, and it is not free software. If it is missing, Unlist opens a text file that says where to get it.

**macOS.** Unpack the zip and move `Unlist.app` into Applications. Open it once; macOS refuses. Then open **System Settings → Privacy & Security**, scroll down and press **Open Anyway**. The window is shown by Apple's WebKit, which is not free software either.

**Linux.** With the `.deb`:

```sh
sudo apt install ./unlist_<version>_amd64.deb
```

It brings WebKitGTK, which shows the window and is free software. Then start Unlist from your applications menu, or type `unlist`.

With the `.tar.gz`, install WebKitGTK first (on Fedora: `sudo dnf install webkit2gtk4.1`), unpack, and run the program:

```sh
tar -xzf unlist-<version>-linux-x86_64.tar.gz
./unlist-<version>-linux-x86_64/bin/unlist
```

**If you do not want any of this**, run [the server](#the-server), for example on a Linux computer, and open it in any browser.

Where this guide says `unlist` on the command line: after the `.deb` that is just `unlist`; on a Mac it is `/Applications/Unlist.app/Contents/MacOS/unlist`.

The app has no login. Only this computer can reach it, and whoever uses your user account can open it. Continue with [first run](first-run.md).

## Where your data is

| | Data folder | Encryption key |
|---|---|---|
| Windows | `%LOCALAPPDATA%\Unlist\data` | `%APPDATA%\Unlist\unlist.key` |
| macOS | `~/Library/Application Support/Unlist/data` | `~/Library/Application Support/Unlist/unlist.key` |
| Linux | `~/.local/share/unlist` | `~/.config/unlist/unlist.key` |
| Container | `./data` next to `compose.yaml` | `./key/unlist.key` |

(On Linux, `XDG_DATA_HOME` and `XDG_CONFIG_HOME` move them, if you set these.)

The data folder holds the database `unlist.sqlite3`, the stored replies and evidence, and the backups made on the command line. It is personal data about your household: keep it private.

### The key

The **key** encrypts the stored mailbox passwords and the language-model key. Nothing else is encrypted. It is made on the first start and kept apart from the data, so that a copy of the data, or a backup, never holds it.

Keep a copy somewhere safe, for example in a password manager. If you lose it, you only have to [enter those passwords again](backup.md#without-the-key). On a Mac, copying the whole `Unlist` folder copies the data and the key together: do not store that copy as if it were a backup.

## When something fails

- **The app** writes what went wrong into `unlist.log` in the data folder. If the window cannot open at all, a text file with the reason opens instead. "Unlist is already running with this data" means another copy is open.
- **The server** writes to its terminal; with a container, read `docker compose logs unlist`.

Read the log before you send it to anyone, and take personal data out.

## The server

The server has one account, the Operator's, and speaks plain HTTP on port 8000.

### With a container

You need Docker with the Compose plugin and about 1 GB of free disk space.

```sh
git clone https://github.com/Hjiaky/Unlist.git
cd Unlist
docker compose up -d --build
docker compose logs unlist
```

The log names the new key and shows a line like

```
Unlist: create the account at http://localhost:8000/setup/<long code>/
```

Open that address and choose a user name and a password. From another device, write the computer's name or IP address in place of `localhost`. The code keeps others in your network from taking the account first. It changes with every start, so take the newest line.

Then copy the key somewhere safe. `sudo` is needed only if your user cannot read the file:

```sh
sudo cp key/unlist.key /somewhere/safe/unlist.key
```

In [`compose.yaml`](../../compose.yaml), change `TZ` to your time zone (for example `Europe/London`). Dates and deadlines follow it.

```sh
docker compose stop           # stop, keep everything
docker compose up -d          # start again
docker compose down           # remove the container; ./data and ./key stay
```

### Without a container

[Build Unlist](../../README.md#build-it-yourself), or take the Linux download, and run:

```sh
unlist serve
```

It uses the [folders above](#where-your-data-is) of the user who runs it, prints the setup address, and runs until you press Ctrl+C. The app and a server cannot use the same data at the same time.

The Windows download prints nothing in a terminal, so you would not see the setup address. Run the server on Linux or macOS, or in a container.

### From other devices

Open `http://<computer name or IP address>:8000`. The server accepts only names a home network gives out: an IP address, a single word, or a name ending in `.local`, `.lan`, `.home`, `.internal`, `.home.arpa`, `.fritz.box` or `.localhost`.

This connection is **not encrypted**. That is acceptable in a home network you trust, not over the internet. Do not forward port 8000 on your router; use a VPN to your home network, or a proxy with HTTPS as below. After five failed logins from one address, it has to wait 15 minutes.

### Behind your own HTTPS proxy

A **reverse proxy** is a program of yours, such as Caddy or nginx, that handles the encryption and passes requests on to Unlist.

Set `UNLIST_PUBLIC_ORIGIN` to the address people type, starting with `https://`. Unlist then:

- listens only on the computer itself (`127.0.0.1`),
- accepts only that host name,
- believes the proxy's `X-Forwarded-For` header (who is asking, used to count failed logins) only from this computer,
- sends cookies and a security header (HSTS) that tell browsers to use HTTPS only.

If the proxy runs **on another computer or in another container**, also set `UNLIST_PROXY` to its IP address (one address). Unlist then listens everywhere, but believes only that address. A proxy on the computer that reaches a container counts as "elsewhere": give the address of the container network's gateway, often like `172.17.0.1`. With the shipped compose file this command shows it, if the folder is called `Unlist`:

```sh
docker network inspect unlist_default --format '{{(index .IPAM.Config 0).Gateway}}'
```

Then in `compose.yaml`, publish the port for the computer only, set both values, and run `docker compose up -d`:

```yaml
    ports:
      - "127.0.0.1:8000:8000"
    environment:
      TZ: Europe/Berlin
      UNLIST_PUBLIC_ORIGIN: https://unlist.example.org
      UNLIST_PROXY: 172.18.0.1     # your gateway
```

The proxy must pass the original `Host` header. Do not limit the size of uploads (mail exports can be many gigabytes), and allow slow answers, about 10 minutes.

Caddy does both headers by itself:

```caddyfile
unlist.example.org {
    reverse_proxy localhost:8000
}
```

For nginx, inside your `server` block with its certificate:

```nginx
client_max_body_size 0;
proxy_read_timeout 600s;
proxy_request_buffering off;

location / {
    proxy_pass http://127.0.0.1:8000;
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-For $remote_addr;
}
```

These two examples were not tried with Unlist; check them against your proxy's documentation.

### Change the password

```sh
unlist password
```

In a container:

```sh
docker compose exec --user unlist unlist unlist password
docker compose restart unlist
```

The words after `exec` are: the user inside the container, the service in `compose.yaml`, then the command `unlist password`. It names the account, asks twice, and wants at least 12 characters. Restart the server afterwards: that logs everybody out. There is no "forgot password" email.

## Updates

Unlist never looks for a new version on its own. Press **Look for updates** in the settings. That asks GitHub, a nonfree service, which learns your internet address and nothing else. Nothing is downloaded or installed; you get a link.

1. [Make a backup](backup.md).
2. Replace the program:
   - **App:** close Unlist, then put the new program in place of the old one (install the new `.deb`, or replace `Unlist.exe` or `Unlist.app`).
   - **Container:** `git pull`, then `docker compose up -d --build`.
3. Start it. Your data stays and is brought up to date by itself. A newer data folder cannot be opened by an older Unlist: to go back, restore the backup into an empty one.

## Move from the app to a server

1. In the app, open **Settings → Backup** and press **Download backup**. The file lands in your Downloads folder.
2. Copy your [key](#the-key) too, if you saved mailbox passwords or a language-model key.
3. On the server, [restore](backup.md#restore) into an empty Unlist, **before** you create the account.
4. Start the server and create the account from the log.

## Settings

Unlist works without any of these. They are environment variables: in a container, write them under `environment:` in `compose.yaml`.

| Setting | Default | What it does |
|---|---|---|
| `UNLIST_DATA_DIR` | see [above](#where-your-data-is); `/data` in the container | Where the data is. |
| `UNLIST_KEY_FILE` | see above; `/key/unlist.key` in the container | Where the key is. |
| `UNLIST_KEY` | not set | The key itself, as text, instead of the file. Treat it like a password. |
| `UNLIST_PORT` | `8000` | The server's port. In a container, change the left number under `ports:` instead. |
| `UNLIST_PUBLIC_ORIGIN` | not set | The HTTPS address of your proxy. [See above](#behind-your-own-https-proxy). |
| `UNLIST_PROXY` | not set | The proxy's IP address, if it is not on the same computer. |
| `UNLIST_SOURCE_URL` | the release on GitHub | Where the source of your version is, if you changed Unlist and let others use it (the AGPL asks for this). |
| `TZ` | the computer's; `Europe/Berlin` in `compose.yaml` | The time zone, in a container. |

## Remove it

Delete the program (or `docker compose down`), then the data folder and the key. Nothing else holds your data, apart from backups and downloads you saved yourself.

## Next

[First run](first-run.md).
