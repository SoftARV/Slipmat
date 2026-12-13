# Controlling Slipmat from an iPhone

`slipmat-remote` serves Slipmat's controls over HTTP on the local network, in a
shape iPhone Shortcuts can use directly — and since a Shortcut's name is
something you can say to Siri, that makes it voice control too.

It is a client of `slipmatd`, like the windows are, and starts the daemon if a
request arrives while none is running.

## Turning it on

It is off until chosen, because it opens a port on the network:

```bash
make install
echo remote=on >> ~/.config/slipmat/slipmatd.ini
slipmat-remote --show-token      # the password a Shortcut sends
```

Then restart the daemon (Quit from the tray, open Slipmat again). `slipmatd`
starts `slipmat-remote` beside itself, restarts it if it dies, and takes it
down when it leaves — the remote's stdin is a pipe only the daemon holds, so it
goes even when the daemon is killed.

The daemon only stops its hidden Chromium when idle, never itself, so the
remote stays reachable as long as the daemon is up; a request wakes the
sidecar the same way opening a window does.

It listens on port **7789**. From the phone, use `http://<hostname>.local:7789`
(needs Avahi running on this machine) or the machine's LAN address.

Every request needs the header

```text
Authorization: Bearer <token>
```

and only addresses on the local network are answered. It is plain HTTP: anyone
on the same network can read the traffic, so treat the token as a remote-control
password, not an account password. Delete `~/.config/slipmat/remote.token` and
restart the service to make a new one.

Sign-in, sign-out, quitting and FairPlay authentication are never exposed.

## In Shortcuts

Step-by-step recipes, with the Chinese names of each action, are in
[remote-shortcuts.md](remote-shortcuts.md).

Every call is one **Get Contents of URL** action: method, the header above, and
for `POST` a JSON body (or the same fields in the query string).

**Every reply has `speech`** — a sentence to end the Shortcut with
**Speak Text**, so Siri answers in words. Failures are still HTTP 200 with
`ok: false` and a `speech` saying what went wrong, because any other status
becomes an English error dialog that Siri cannot read out.

**Lists have `choices`** — label → id, in order. Pass it to
**Choose from List**, then **Get Dictionary Value** for the chosen key, and send
that id to `/v1/play/pick`.

**Lists with covers:** add `format=vcard`. Then **Set Name** to `x.vcf`,
**Get Contacts from Input**, **Choose from List** — each row shows its cover —
and read the chosen contact's **Notes**, which is the id for `/v1/play/pick`.

### Shortcuts worth making

Name them with a prefix: Siri gives "下一首" and "暫停" to the iPhone's own
player before any Shortcut sees them.

| Say | Does |
| --- | --- |
| 電腦在播什麼 | `GET /v1/status` → Speak `speech`; `GET /v1/artwork` → Quick Look |
| 電腦播放 | Ask for Input → `POST /v1/play/search {"q": …}` → Speak |
| 電腦下一首 / 上一首 | `POST /v1/next` / `/v1/previous` → Speak |
| 電腦暫停 / 繼續 | `POST /v1/pause` / `/v1/play` (or `/v1/toggle`) |
| 電腦隨機播放 | `POST /v1/mode {"shuffle": "toggle"}` → Speak |
| 電腦找歌 | Ask → `GET /v1/search?q=…&format=vcard` → choose → `POST /v1/play/pick` |
| 電腦播放佇列 | `GET /v1/queue` → choose from `choices` → `POST /v1/queue/jump {"index": …}` |

`/v1/play/search` reads a kind off the front of what was said: "專輯 范特西"
plays the album, "歌單 …" a playlist, "歌手 周杰倫" a shuffle of their songs.
Anything else is a song, played with the rest of the results queued behind it.

The first run asks to **allow Shortcuts to reach the local network**. Say yes,
or every request fails without a message.

## Endpoints

| | | Body / query |
| --- | --- | --- |
| `GET` | `/v1/status` | — |
| `GET` | `/v1/artwork` | — (the current cover, `image/jpeg`) |
| `POST` | `/v1/play` `/v1/pause` `/v1/toggle` `/v1/next` `/v1/previous` | — |
| `POST` | `/v1/seek` | `seconds` |
| `POST` | `/v1/volume` | `percent` 0–100, or `change` ±n |
| `POST` | `/v1/mode` | any of `shuffle`, `autoplay` (`true` `false` `toggle`), `repeat` (`off` `one` `all` `next`) |
| `GET` | `/v1/queue` | — |
| `POST` | `/v1/queue/jump` | `index` (from 0) |
| `POST` | `/v1/queue/add` | `id` or `ids`, `next` |
| `POST` | `/v1/queue/play` | `ids`, `index`, `mode` (`inOrder` `shuffled`) |
| `GET` | `/v1/search` | `q`, `type` (`songs` `albums` `artists` `playlists`), `offset`, `scope=library`, `format=vcard` |
| `GET` | `/v1/library/{songs\|albums\|artists\|playlists}` | `q`, `offset`, `limit`, `format=vcard` |
| `GET` | `/v1/open/{kind}/{id}` | `format=vcard` — kind as the daemon spells it: `album`, `libraryAlbum`, … |
| `POST` | `/v1/play/search` | `q`, `type`, `shuffle` |
| `POST` | `/v1/play/pick` | `id` from the last list shown, `shuffle` |
| `POST` | `/v1/play/collection` | `kind`, `id`, `shuffle` |

`/v1/play/pick` plays from **the last list this remote served** — search,
library or page — so the rest of that list is queued behind the pick rather
than a queue of one. Search again if it says the id is not in the list.

## Testing it from this machine

```bash
T=$(slipmat-remote --show-token)
curl -s -H "Authorization: Bearer $T" localhost:7789/v1/status
curl -s -H "Authorization: Bearer $T" -XPOST -d '{"q":"晴天"}' localhost:7789/v1/play/search
```
