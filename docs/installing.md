# Installing Lerevar

Lerevar ships as native packages for the desktop app and as a separate package
for the headless host daemon. Every download lives on the
[releases page](https://github.com/loragea/lerevar/releases).

- [Which package do I want?](#which-package-do-i-want)
- [Debian and Ubuntu](#debian-and-ubuntu)
- [Fedora and other rpm distributions](#fedora-and-other-rpm-distributions)
- [Arch Linux](#arch-linux)
- [AppImage](#appimage)
- [Windows](#windows)
- [Where your files live](#where-your-files-live)
- [How updates arrive](#how-updates-arrive)
- [What Lerevar does not install](#what-lerevar-does-not-install)

## Which package do I want?

| You are                                | Take                                             |
| -------------------------------------- | ------------------------------------------------ |
| A player on Debian, Ubuntu, or Mint    | `Lerevar_<version>_amd64.deb`                    |
| A player on Fedora, RHEL, or openSUSE  | `Lerevar-<version>-1.x86_64.rpm`                 |
| A player on Arch                       | `packaging/arch/lerevar/PKGBUILD`                |
| A player on any other Linux            | `Lerevar_<version>_amd64.AppImage`               |
| A player on Windows                    | `Lerevar_<version>_x64-setup.exe`                |
| Running a dedicated server             | `lerevar-host_<version>_amd64.deb`, or the tarball |

Installed it? The README goes on from there, step by step:
[Your first server](../README.md#your-first-server).

The desktop app and the host daemon are separate packages and can be installed
on the same machine; the app is a GUI that also hosts, the daemon is the same
hosting with no GUI. Server operators want
[headless hosting](headless-hosting.md).

## Debian and Ubuntu

Debian 12 or newer, Ubuntu 22.04 or newer — anything with
`libwebkit2gtk-4.1-0`.

```sh
sudo apt install ./Lerevar_<version>_amd64.deb
```

`apt install ./file.deb` (note the `./`) pulls the two runtime dependencies —
`libwebkit2gtk-4.1-0` and `libgtk-3-0` — from the archive. `dpkg -i` does not;
if you use it, follow with `sudo apt -f install`.

Lerevar then appears in your application menu, or runs as `lerevar` from a
terminal.

The daemon package is installed the same way:

```sh
sudo apt update
sudo apt install ./lerevar-host_<version>_amd64.deb
```

What to do next is in
[From nothing to a running server](headless-hosting.md#from-nothing-to-a-running-server).

## Fedora and other rpm distributions

Fedora 38 or newer; the package requires `webkit2gtk4.1` and `gtk3`.

```sh
sudo dnf install ./Lerevar-<version>-1.x86_64.rpm
```

On openSUSE use `sudo zypper install ./Lerevar-<version>-1.x86_64.rpm`. The
package name for the webview differs between rpm distributions, so if the
install complains about a missing `webkit2gtk4.1`, install your distribution's
WebKitGTK 4.1 package first and retry.

There is no rpm of the daemon on the releases page. Build one from
`packaging/rpm/lerevar-host.spec`, or use the tarball.

## Arch Linux

Two PKGBUILDs live in the repository — one for the desktop app, one for the
daemon. They build from the release tarball of a tag, which takes a while:

```sh
sudo pacman -S --needed base-devel git
git clone https://github.com/loragea/lerevar.git
cd lerevar/packaging/arch/lerevar
makepkg -si
```

`packaging/arch/lerevar-host/` is the same procedure for the daemon. Neither
is on the AUR.

## AppImage

The lowest-friction route on a distribution nothing else covers: one file, no
package manager, no root.

```sh
chmod +x Lerevar_<version>_amd64.AppImage
./Lerevar_<version>_amd64.AppImage
```

It carries its own copy of the WebKitGTK stack, so it needs little beyond a
working desktop. If it says "Cannot mount AppImage", install your distribution's
`fuse3` package, or start it with `--appimage-extract-and-run`. It does not
register itself in your application menu — that is what the deb and rpm are for.

## Windows

Windows 10 or newer, with the Microsoft Edge WebView2 runtime (already present
on Windows 11 and on any up-to-date Windows 10; the installer fetches it if it
is missing).

Run `Lerevar_<version>_x64-setup.exe`. It installs for the current user, so it
needs no administrator rights.

If the browser holds the file back because it "isn't commonly downloaded",
choose **Keep**. The installer is not signed, so Windows also stops it the first
time with "Windows protected your PC". Check that you downloaded it from the
[releases page](https://github.com/loragea/lerevar/releases), then choose
**More info** and **Run anyway**.

`Lerevar_<version>_x64_en-US.msi` is the same application as an MSI, for
deployment by policy. Do not use it for a normal install — the in-app updater
only knows how to run the `-setup.exe`.

## Where your files live

Two separate places, and neither is inside the installed package.

**Settings** — `config.json`, which records your instances, your Morrowind
`Data Files` path, and the sync port:

| Platform | Path                                                       |
| -------- | ---------------------------------------------------------- |
| Linux    | `~/.local/share/io.github.loragea.lerevar/config.json`         |
| Windows  | `%APPDATA%\io.github.loragea.lerevar\config.json`              |
| macOS    | `~/Library/Application Support/io.github.loragea.lerevar/config.json` |

It also holds the passwords of your servers, so on Linux and macOS only you can
read it. If Lerevar cannot read the file when it starts, it renames it to
`config.unreadable-1.json` in the same folder, tells you so, and starts as if it
were new. To get your settings back, close Lerevar, repair that file and name it
`config.json` again.

`io.github.loragea.lerevar` is the application identifier. It is not to change:
that would move every existing installation's settings out from under it.

**Instances** — the game data itself: each instance's mods, its TES3MP build,
and its saves. You choose the location during first-time setup; the default is
`Lerevar/instances` under the same user data directory:

| Platform | Default                                |
| -------- | -------------------------------------- |
| Linux    | `~/.local/share/Lerevar/instances`     |
| Windows  | `%APPDATA%\Lerevar\instances`          |

These can be large — a heavily modded instance runs to tens of gigabytes — so
if your home directory is on a small disk, point the data directory somewhere
else during setup.

Removing the package leaves both alone. To start over, delete them by hand.

## How updates arrive

Lerevar checks the releases page at startup and tells you when a newer version
exists, but what it offers to do about it depends on how you installed it.

| Installed as       | What happens                                                        |
| ------------------ | ------------------------------------------------------------------- |
| Windows `-setup.exe` | Lerevar downloads the new installer, launches it, and closes. It asks first if you run a server, since that stops too. |
| deb                | Lerevar links you to the release page; install the new `.deb`.       |
| rpm                | Same — download and `dnf install` the new one.                       |
| Arch               | Same — bump `pkgver` in the PKGBUILD and `makepkg -si` again.        |
| AppImage           | Same — download the new AppImage and replace the old file.           |

Only Windows installs itself in place. On Linux the package you installed from
owns the files, so Lerevar refuses to write over them and points at the release
page instead.

The TES3MP runtime updates separately and is not part of this: a server tells
your client which TES3MP version it needs, and Lerevar installs that into the
instance. See [the README](../README.md#trusted-runtime-sources).

## What Lerevar does not install

**Morrowind.** Lerevar needs a legitimate copy of Morrowind — from Steam, GOG,
or a disc — and asks for the path to its `Data Files` directory during setup.
It never downloads or redistributes game data. Most servers also need the two
expansions, Tribunal and Bloodmoon, which the Game of the Year Edition sold on
Steam and GOG includes. Lerevar compares your copy with what a server needs when
you join and at every sync. When a file is missing, or is an edition the server
does not accept, it says so before it downloads anything, and lets you choose
another copy of the game.

**Your own OpenMW or TES3MP.** Each server you join has its own copy of TES3MP
and its own settings, key bindings and logs, in the folder `profile` of its
instance. Neither another server nor an OpenMW or TES3MP you installed yourself
shares a file with it, and they may be of different versions. A new server starts
with the settings you last played with on the same OpenMW version, or else with
the `settings.cfg` of your own OpenMW.

**Your graphics.** You choose them in the game's menus or in `settings.cfg`, and
they stay as you set them. A server can have settings of its own, such as normal
maps for its mods. Those hold while you play there, and yours come back when the
game ends.

On Windows, three things still go by `Documents\My Games\OpenMW`:

- **Official TES3MP 0.8.1 as you play.** While it runs, the server's `openmw.cfg`
  stands in for yours there, and so do the settings that the server has of its
  own. Yours come back when the game ends. What you change in the game's menus,
  keys included, is kept there too, for every such server and for your own
  OpenMW. If Lerevar or your computer went down in the middle, start Lerevar
  again. If you have written a new `openmw.cfg` by then, it stays, and the one
  from before the game is beside it as `openmw.before-lerevar.cfg`.
- **A server you host,** whatever its version. It reads and logs there.
- **A `tes3mp-client.cfg` of your own,** if you have made one there. Any TES3MP
  reads it and could follow it to another server, so Lerevar asks you to rename it
  before it starts the game.

Lerevar's window does not close while the game runs, because it takes the
server's settings out of yours when the game ends.

**Mods.** Mods come from the server you join, from that server's operator, and
only for servers you choose to sync with. Read the mod-redistribution notice in
[the README](../README.md#important-disclaimer-notice--read-before-hosting-or-sharing-mods)
before hosting or sharing anything.
