# Host Horizon Server in an unprivileged Proxmox container

Run the Linux server directly in a Proxmox VE LXC container. The guest needs no desktop,
Horizon Launcher or Java runtime when you import prepared game files. This example uses a
Debian 13 x86-64 guest with systemd, an address on your LAN and a user named `horizon`.

## Create the guest

In **Create CT**, choose a Debian template, keep **Unprivileged container** checked and
enable **Start at boot** if the server should come back after a host restart. Give the guest
a stable address and enough disk for the game files, world and backups. Players connect to
the guest on TCP port 25565 by default. Allow that port from the networks you play on.
Leave the control API and web panel on loopback.

For the simplest layout, keep the server folder on the guest's root disk. For separate
storage, add a storage-backed mount point at `/home/horizon/survival` after creating the
account below and before running `install -d`. Select **Backup** for that volume if it should be part of the container backup.
Proxmox excludes host bind mounts from `vzdump`, and their ownership depends on the guest's
UID mapping. See [Proxmox mount points](https://pve.proxmox.com/pve-docs/chapter-pct.html#pct_mount_points)
and [container backups](https://pve.proxmox.com/pve-docs/chapter-vzdump.html).

In the **guest console**, as root, set up the account and its persistent folder. The commands
assume a fresh guest. Set up SSH access for `horizon` using your usual login method.

```sh
apt-get update
apt-get install ca-certificates curl openssl tar gzip openssh-server dbus-user-session
adduser horizon
loginctl enable-linger horizon
```

If using a separate volume, mount it now. Then set up the server directory inside the guest.

```sh
install -d -o horizon -g horizon -m 750 /home/horizon/survival
```

[Lingering](https://www.freedesktop.org/software/systemd/man/latest/loginctl.html)
lets the user's service start when the guest boots and stay up after logout.

## Install and import the game files

Log in to the guest over SSH as `horizon`. This gives systemd a user session for the service.
Install a [signed release](hosting.md#1-install) and check the version.

```sh
curl -fsSL https://dl.playhorizon.dev/install/install.sh -o install.sh
sh install.sh --dir "$HOME/apps/horizon" --bin "$HOME/bin"
export PATH="$HOME/bin:$PATH"
horizon-server version
```

Use your own Minecraft Java Edition files. On the computer where you have Minecraft,
[install the server tools](hosting.md#1-install) to get `horizon-prepare`, then
[prepare the files](hosting.md#2-prepare-the-game-files) for the server's version.
With a local Java 25 runtime, an existing Minecraft installation and the matching server jar,
`horizon-prepare --prepare --server-jar /path/to/server.jar` works from a terminal.
Find the resulting `26.4.1` folder containing `horizon-resources.json`.

From that computer, copy the entire folder to the guest. Replace the source path and
`mc.lan` with your own. Keep the files private.

```sh
scp -r /path/to/26.4.1 horizon@mc.lan:
```

Back in the guest as `horizon`, import the copy and answer the [first-run questions](hosting.md#3-first-run).
Read the Minecraft EULA and accept only if you agree. Keep online mode and the whitelist
enabled and enter your own Java player name.

```sh
cd "$HOME/survival"
horizon-server import-resources "$HOME/26.4.1"
horizon-server init
```

The import checks the version and files before copying them. With this fresh install it
prints a destination under `~/apps/horizon/game-files/horizon-client/26.4.1`. Updates keep
that directory. Once the import succeeds, the staging copy in `~/26.4.1` is disposable.

## Run, back up and update

Run these commands as `horizon` in `~/survival`. In a new shell, put `$HOME/bin` on
`PATH` again if needed. The service takes its name from this folder.

```sh
horizon-server service print
horizon-server service install
horizon-server status
journalctl --user -u horizon-server-survival.service -n 50
```

Installation enables and starts the service. Give the world time to load, then join at
`mc.lan:25565`. Use `systemctl --user stop horizon-server-survival.service` for a planned
shutdown and `systemctl --user start horizon-server-survival.service` to bring it back.
Allow the service up to three minutes to save before shutting down the guest.

The world, `server.toml`, player lists and default `backups/` live in `~/survival`.
Before an update, make a named [backup](hosting.md#7-backups) and copy the resulting ZIP
off the guest. Keep a separate copy of any mods and external configuration you use.

```sh
horizon-server backup before-update
horizon-server backups
horizon-server update --check
```

When ready, run `horizon-server update` and check `horizon-server status` again.
An [update](hosting.md#5-commands) switches the installed release. `horizon-server rollback`
switches the release back and keeps the current world. To recover world data, use
[restore](hosting.md#7-backups) with the chosen backup instead.

## Using an OCI image

For a Docker host, follow the [local image build](hosting.md#9-docker-build-it-yourself).
Keep the prepared directory outside the build context, mount it read-only at
`/opt/horizon/.local/horizon-client/26.4.1` and reuse the writable `/data` volume across
container replacements. The project tracks [publishing a prebuilt image](https://github.com/horizon-rust/horizon/issues/19271)
separately.
