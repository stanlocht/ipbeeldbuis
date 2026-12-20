# ipbeeldbuis

```
    _       __              __    ____          _
   (_)___  / /_  ___  ___  / /___/ / /_  __  __(_)____
  / / __ \/ __ \/ _ \/ _ \/ / __  / __ \/ / / / / ___/
 / / /_/ / /_/ /  __/  __/ / /_/ / /_/ / /_/ / (__  )
/_/ .___/_.___/\___/\___/_/\__,_/_.___/\__,_/_/____/
 /_/
```

A terminal UI for browsing and playing IPTV streams from M3U playlists.

**Requires [mpv](https://mpv.io) to be installed for playback.**
Supports casting streams directly to a **Chromecast** device on your local network.

---

## Install

### curl (macOS / Linux)

```bash
curl -sSL https://raw.githubusercontent.com/stanlocht/ipbeeldbuis/main/install.sh | bash
```

### pip / uv

```bash
pip install ipbeeldbuis
# or
uv add ipbeeldbuis
```

The binary is downloaded automatically on first run.

### uvx / pipx (no install required)

```bash
uvx ipbeeldbuis
# or
pipx run ipbeeldbuis
```

### Build from source

Requires [Rust](https://rustup.rs).

```bash
cargo install --git https://github.com/stanlocht/ipbeeldbuis
```

---

## Usage

Open a playlist URL or local file. It is saved and becomes your default:

```bash
ipbeeldbuis --source "http://your-provider.com/get.php?username=…&password=…"
ipbeeldbuis --source ./playlist.m3u --name "My list" --epg "http://…/xmltv.php"
ipbeeldbuis --source ./playlist.m3u --no-save    # just this once
```

After that, just run `ipbeeldbuis` to open your default playlist, or pick another:

```bash
ipbeeldbuis --playlist 2          # by number…
ipbeeldbuis -p "my provider"      # …or by name
```

### Managing playlists from the command line

Passwords and tokens in URLs are hidden unless you pass `--show-secrets`.

```bash
ipbeeldbuis playlist list                     # alias: ipbeeldbuis pl ls
ipbeeldbuis playlist show 1                   # details, incl. cached channel count
ipbeeldbuis playlist add URL [--name N] [--epg URL] [--default]
ipbeeldbuis playlist edit 1 --url NEW_URL     # also --name, --epg, --no-epg
ipbeeldbuis playlist default 2                # alias: use
ipbeeldbuis playlist remove 2                 # alias: rm
ipbeeldbuis playlist refresh [1]              # download again on next open
ipbeeldbuis info                              # where settings and cache live
```

Settings are stored in `playlists.json` in your config folder (see `ipbeeldbuis info`),
readable only by you. Set `IPBEELDBUIS_CONFIG_DIR` to keep them elsewhere.

---

## Key bindings

| Key | Action |
|-----|--------|
| `↑ / ↓` or `j / k` | Navigate channels |
| `← / →` or `h / l` | Switch category tabs |
| `/` | Search |
| `t` | Toggle content filter (All / Live / Movies / Series) |
| `e` | Toggle EPG panel (Now / Next) |
| `s` | Settings: manage and switch playlists |
| `a` | Add a new playlist |
| `Enter` | Play selected channel |
| `c` | Cast selected channel to Chromecast |
| `q` | Quit |

### Settings screen

| Key | Action |
|-----|--------|
| `Enter` | Open the selected playlist (and make it the default) |
| `a` / `e` | Add / edit (name, URL, EPG URL) |
| `d` | Delete (asks to confirm) |
| `D` | Set as default without opening |
| `r` | Download again |
| `v` | Show / hide passwords |
| `Esc` | Back to the channel list |

If a playlist can't be downloaded, the last cached copy is used. If there is none,
you can retry, fix the URL in settings, or quit.

---

## Chromecast

Press `c` on a channel. ipbeeldbuis looks for Chromecasts on your network for a few
seconds, lets you pick one if there are several, and sends the stream to it. While
casting, `c` opens Pause / Resume / Stop, and `Enter` still plays locally in mpv.

The Chromecast fetches the stream itself, so it must be able to reach your provider.
HLS (`.m3u8`) streams work best. Raw MPEG-TS streams (`.ts`, common for Xtream live
channels) aren't supported by the Chromecast and are refused.

---

## EPG

If your M3U playlist includes an EPG URL in its header (`url-tvg="..."`), the EPG is loaded automatically. You can also set or override the EPG URL per playlist in the settings screen (`s`).
