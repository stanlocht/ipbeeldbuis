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

Press `c` on a channel. ipbeeldbuis first checks the stream, then looks for
Chromecasts on your network, sends the stream and waits until the Chromecast actually
starts playing. If it doesn't, you get the reason. While casting, `c` opens
Pause / Resume / Stop, and `Enter` still plays locally in mpv.

The Chromecast fetches the stream itself and uses its built-in player, which has limits.
ipbeeldbuis works around the common IPTV problems:

| Stream | What happens |
|--------|--------------|
| HLS (`.m3u8`) | casts; if the provider redirects without CORS headers (which blocks the Chromecast), the redirected address is cast instead |
| Raw MPEG-TS from an Xtream provider (`…/user/pass/123` or `.ts`) | the provider's HLS version (`/live/user/pass/123.m3u8`) is used |
| Other raw MPEG-TS | can't be cast |
| MP4 / WebM | casts |
| MKV | only with Chromecast-compatible codecs |

The codecs matter too. Before casting, ipbeeldbuis reads them from the start of the stream
(shown as `Codecs` in `cast --probe-only`) and warns you about ones your Chromecast can't play:

| Codec | Plays on |
|-------|----------|
| H.264 up to 1080p, AAC or MP3 audio | every Chromecast |
| H.265/HEVC, or anything 4K (often "UHD" channels) | only Chromecast Ultra and Chromecast with Google TV |
| Dolby (AC-3 / E-AC-3) as the only audio | only if your TV or receiver decodes Dolby |
| MPEG-2 video, H.264 High 10 / 4:2:2 / 4:4:4 | no Chromecast |

Xtream accounts often allow only one or two connections at a time. Before playing or
casting, ipbeeldbuis asks your provider how many are in use and warns you when the account
is full (for example when someone you share it with is watching).

To see what happens with a specific channel:

```bash
ipbeeldbuis cast "NPO 1" --probe-only      # only check the stream
ipbeeldbuis cast "NPO 1" --device living   # check, cast, and print every step
ipbeeldbuis cast "NPO 1" --verbose          # …including every message from the Chromecast
```

Every cast attempt is also logged (passwords hidden) to `cast.log` in the cache folder
(`ipbeeldbuis info` shows where).

---

## EPG

If your M3U playlist includes an EPG URL in its header (`url-tvg="..."`), the EPG is loaded automatically. You can also set or override the EPG URL per playlist in the settings screen (`s`).
