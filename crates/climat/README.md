<!--
SPDX-FileCopyrightText: 2026 Miguel Rincon
SPDX-License-Identifier: GPL-3.0-or-later
-->

<p align="center">
  <img src="../../data/icons/hicolor/scalable/apps/dev.miguelrincon.Climat.svg" width="96" alt="The climat icon: the Slipmat record's pattern, pixelated, on a near-black ground">
</p>

# climat

Apple Music in a terminal, in the shape of Winamp.

`climat` is a client of `slipmatd` — the same daemon the GTK app talks to. It
draws what the daemon says and sends what the keyboard asks for, so a terminal
and a window open at once are two views of one player rather than two players.

```
  CLImat
  I Bet You Look Good on the Dancefloor  —  Arctic Monkeys
  Whatever People Say I Am, That's What I'm Not
              ▅▅▅▅▅▃▃   ▅▅▆▆ ▅▅▂   ▁       ▁▅            ▃▁▃          ▁
         ▇▇▇▇▇███████▆▆▆████████▆▇▇█▃▄▄█▆█▂██▇█▄▆▅▇▇▆▇▇▅▇███▇▅▅▆▂▁ ▄▇▂█▅▄▁▃▁▂ ▁▁
  ▄▄▄▄▄▄███████████████████████████████████████████████████████████████████████▆▄▃

  ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━────────────────────────────
  ▶  Playing                                                          1:42 / 2:54
  shuffle on   repeat off   vol ████████░░

  SONGS   albums   artists   playlists   apple music   queue ───────────── [↓ title]
  ┌── filter the library ──────────────────────────────────────────────────┐
  │ mus▌                                                                   │
  └────────────────────────────────────────────────────────────────────────┘
    Addicted To a Memory (feat. Bahari)     Zedd — True Colors
    Aftershock (feat. Jacquie Lee)          Cash Cash — Blood, Sweat & 3 Years

  [space] play/pause   [↑↓] move   [↵] play/open   [⇥] tabs   [/] filter   [Ctrl+C] hide   [q] quit
```

## It needs a graphical session

**This is the honest caveat, and it is not going away.** Apple Music's full
tracks are Widevine-protected, and the only Widevine module on Linux ships
inside Chromium. `slipmatd` therefore runs a hidden Chromium to decode audio,
and Chromium wants a display server even with no window on screen.

So `climat` runs in a terminal, but it needs that terminal to be on a machine
with a desktop session — a terminal emulator under Wayland or X11, or `tmux`
inside one. It will not work over a plain SSH connection to a headless box.
That is a limit imposed by the DRM, not a shortcut taken here.

## First run

When climat shows `[Enter] Sign in to Apple Music`, press `Enter`. Apple's
sign-in window opens over the terminal. Complete the sign-in there; the window
hides, climat loads your library, and the Apple session remains available on
later starts.

## The bars

climat never touches the audio — the sidecar owns the stream — so the
visualiser *listens*, reading a monitor source, the loopback every output
exposes. That is how `cava` and every other visualiser works, and it means the
bars follow whatever is playing, including a track the GNOME window started.

**Only while Slipmat is playing.** A sink's monitor carries the whole machine
mixed together. The record stream asks to be narrowed to the sidecar's own
sink-input — real PulseAudio honours that; `pipewire-pulse` does not, measured —
so what actually keeps a notification chime out of the bars is the player's own
state: no bars unless Slipmat is playing.

One case is left, and it is the honest one to leave: while Slipmat *is* playing,
anything else the machine makes is mixed into what the visualiser reads. Fixing
that properly means PipeWire's own API rather than its PulseAudio emulation,
which is a different backend for a decoration.

It talks PulseAudio rather than PipeWire, because PipeWire ships
`pipewire-pulse` and answers to it — one backend covers both servers. If there
is no audio server to listen to, the bars simply never appear and nothing else
changes.

The windows overlap, so the bars move about every 12ms while each transform
still looks at 46ms of audio — the frame rate and the frequency resolution are
separate things. Two rows rather than one, because a block character gives
eight heights and a bar has to cross an eighth of its range before anything
changes on screen — and coloured from the accent at the bottom to white at the
top. It grows taller with the window — a share of the height, the same way it
takes the width — because the gradient is only worth having once there are rows
for it to run over. Measured on a release build at 1.1% of a core playing, 0.1% paused.

The bars and the seek bar both take the width they are given, the way the lists
do. What is analysed does not change with it: the audio side produces a fixed
set of bands and the drawing side folds them into however many columns there
are, keeping the peak of each — an average is what turns a spectrum into a
smooth hump.

### The `ijkl` cluster

```
      i           move the row up
  j   k   l       queue next · move it down · queue last
```

`i` above `k` is up above down; `j` before `l` is sooner before later. Queueing
works in the library tabs, reordering in the queue — press one in the wrong
place and it says so rather than doing nothing.

## Colours

The accent is Apple Music's red, and the spectrum runs green through yellow to
orange the way Winamp's did. Both are fixed. **Everything else is mixed from your
terminal's own background**, which climat asks for on startup (`OSC 11`) — so
the greys lean the way your theme does instead of being a warm grey chosen
against somebody else's. A terminal that does not answer the query costs a
tenth of a second and gets the original palette.

## Keys

| Key | What it does |
| --- | --- |
| `space` | Play / pause |
| `z` `b` | Previous / next track |
| `←` `→` | Seek five seconds |
| `s` `r` | Shuffle / repeat |
| `u` | Autoplay: Apple Music keeps playing similar songs when the queue ends |
| `-` `=` | Volume — the same one your desktop's audio panel shows |
| `1` – `4` | Songs · albums · artists · playlists |
| `5` | All of Apple Music |
| `6` | The queue |
| `⇥` | Walk the tabs |
| `/` | Filter the library, or search Apple Music |
| `o` | Order by the next thing this section can be sorted by |
| `t` | On Apple Music: what kinds of thing to search for |
| `O` | Turn that order round |
| `esc` | Out of a page, then out of a filter |
| `↑` `↓` | Move the cursor |
| `Home` | Put the cursor back on the playing track |
| `↵` | Sign in when prompted; otherwise play the selected track or open its album |
| `j` | Queue it to play next |
| `l` | Queue it at the end |
| `J` `L` | On an album or playlist: queue all of it next, or at the end |
| `v` | Albums, artists and playlists as a list or as a grid of covers |
| `d` | Remove it from the queue |
| `i` `k` | Move it up / down in the queue |
| `Ctrl+C` | Hide — leave, and let the music keep playing |
| `q` | Quit — stop the daemon and the music with it |

A `▸` marks a row that opens a page rather than playing. A rule runs to the far end of the strip, carrying whatever
that tab has to say about itself — the order on a library section, the number of
tracks on the queue, nothing on Apple Music.

**Each section keeps its own order**, because the keys differ with the data: an
album has a year and a date added, a playlist has neither an artist nor a year,
and a library artist carries only a name — so `o` there says there is nothing
else to sort by rather than pretending. Songs have no date added at all, which
is measured rather than assumed: 0 of 541 carry one.

`j` and `l` put a track in the queue without disturbing what is playing —
straight after the current track, or at the end. They work on songs; an album
has no playable id of its own, so open it first and queue from inside.

**Each tab keeps its own text.** A filter belongs to the list it was typed for,
the same way a sort does — so narrowing Songs leaves Albums alone, and coming
back finds it as you left it. Apple Music keeps its query too, because that one
is a question already answered and losing it would mean asking again. The queue
has no field at all.

`/` opens a field under the tabs, the width of the window, whose own border says
what typing there will do — filter the library on a library tab, search Apple
Music on that one. Two different questions, and the answer changes with the tab.

Searching Apple Music asks for everything by default — a few artists, playlists
and albums, then songs — and `t` narrows it to one kind, shown where a library
section shows its order. More results arrive as you scroll: a page is asked for
before the cursor reaches the end, because a round trip to Apple takes long
enough that asking at the last row means stopping at the last row.

**Who answers decides what a keystroke costs.** Over the library the list
narrows as you type, which is affordable because it never reaches Apple — the
daemon replies from the library it already holds, a round trip to a local
socket. Over Apple Music every query is a real request to somebody else's API,
so typing only edits the text and `↵` is what sends it. Same box, same key, two
rules, and the bottom row says which one is in force.

Each key is bracketed, so it reads as something to press rather than as the
first word of its own label. The bottom
row changes with which pane has focus — only the queue reorders,
only the library filters — and shows the keys that fit, dropping the least essential first —
so a narrow window loses the reorder hints rather than losing the row. Leaving
and quitting are always on it.

**One pane, six tabs.** The queue is somewhere you go rather than something
always on screen — a permanently visible queue costs rows every moment nobody
is reading it, and on a short window it and the library were both too small to
use. `6` goes there and any other tab key comes back — it gets no hint of its own,
because `1-6` already says it.

Nothing here edits the queue directly. A key sends a request and the rows move
when the daemon echoes, which is what keeps a terminal and a GTK window from
disagreeing about what is playing. The cursor is the exception: it is where
*this* terminal is looking, so it moves the instant you press a key.

`Ctrl+C` and `q` are the whole difference between closing the window and
closing the player. Ctrl+C is what a terminal already means, and it is the right
key for the one that leaves the music playing; `q` is the one that takes the
player with it, and it is refused while another Slipmat client is open, because
quitting would take the player from a window somebody else is looking at.

## Running it

```
cargo run -p climat
```

The daemon starts itself on the first connection, so there is nothing to enable
and no service to install.
