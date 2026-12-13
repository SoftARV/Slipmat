#!/usr/bin/env python3
# SPDX-FileCopyrightText: 2026 Miguel Rincon
# SPDX-License-Identifier: GPL-3.0-or-later
"""Write iPhone Shortcuts that drive slipmat-remote, one .shortcut per command.

    packaging/shortcuts/generate.py [--host HOST] [--port 7789] [--out DIR]

The address and the token are written into every file, so the output holds a
secret and must never be committed — hence the default of a directory outside
the repository. The files are unsigned: iOS 15 and later import only signed
shortcuts, so sign them on a Mac first:

    shortcuts sign --mode anyone --input 電腦下一首.shortcut --output signed/電腦下一首.shortcut

A shortcut's name is its file name, and that name is also what Siri answers to.
"""

import argparse
import pathlib
import re
import plistlib
import socket
import subprocess
import sys
import uuid

OBJ = "￼"  # where a variable sits inside a text field


class Var:
    def __init__(self, uid, name):
        self.uid, self.name = uid, name

    def ref(self):
        return {"OutputUUID": self.uid, "OutputName": self.name, "Type": "ActionOutput"}

    def attachment(self):
        return {"Value": self.ref(), "WFSerializationType": "WFTextTokenAttachment"}


def text(*parts):
    """A text field: literal strings and variables, in order."""
    s, atts = "", {}
    for part in parts:
        if isinstance(part, Var):
            # Ranges count UTF-16 units, as NSString does.
            pos = len(s.encode("utf-16-le")) // 2
            atts[f"{{{pos}, 1}}"] = part.ref()
            s += OBJ
        else:
            s += part
    return {
        "Value": {"string": s, "attachmentsByRange": atts},
        "WFSerializationType": "WFTextTokenString",
    }


TEXT, NUMBER = 0, 3


def fields(items):
    """A dictionary field: [(key, value, kind)], value a str or a Var."""
    return {
        "Value": {
            "WFDictionaryFieldValueItems": [
                {"WFItemType": kind, "WFKey": text(key), "WFValue": text(value)}
                for key, value, kind in items
            ]
        },
        "WFSerializationType": "WFDictionaryFieldValue",
    }


class Shortcut:
    def __init__(self, base, token):
        self.base, self.token, self.actions = base, token, []

    def add(self, ident, params, out=None):
        uid = str(uuid.uuid4()).upper()
        self.actions.append(
            {
                "WFWorkflowActionIdentifier": f"is.workflow.actions.{ident}",
                "WFWorkflowActionParameters": {"UUID": uid, **params},
            }
        )
        return Var(uid, out)

    def request(self, method, path, body=None, url=None):
        params = {
            "WFURL": url if url is not None else text(self.base + path),
            "WFHTTPMethod": method,
            "ShowHeaders": True,
            "WFHTTPHeaders": fields([("Authorization", "Bearer " + self.token, TEXT)]),
        }
        if body:
            params["WFHTTPBodyType"] = "JSON"
            params["WFJSONValues"] = fields(body)
        return self.add("downloadurl", params, "Contents of URL")

    def value(self, of, key):
        return self.add(
            "getvalueforkey",
            {
                "WFInput": of.attachment(),
                "WFGetDictionaryValueType": "Value",
                "WFDictionaryKey": key if isinstance(key, dict) else text(key),
            },
            "Dictionary Value",
        )

    def say(self, reply):
        """Show the reply's `speech`: Siri reads it aloud, the screen shows it."""
        self.add("showresult", {"Text": text(self.value(reply, "speech"))})

    def ask(self, prompt):
        return self.add(
            "ask", {"WFAskActionPrompt": prompt, "WFInputType": "Text"}, "Provided Input"
        )

    def choose(self, of, prompt):
        return self.add(
            "choosefromlist",
            {"WFInput": of.attachment(), "WFChooseFromListActionPrompt": prompt},
            "Chosen Item",
        )

    def plist(self):
        return {
            "WFWorkflowActions": self.actions,
            "WFWorkflowClientVersion": "2302.0.4",
            "WFWorkflowMinimumClientVersion": 900,
            "WFWorkflowMinimumClientVersionString": "900",
            "WFWorkflowIcon": {
                "WFWorkflowIconStartColor": 4282601983,
                "WFWorkflowIconGlyphNumber": 59511,
            },
            "WFWorkflowImportQuestions": [],
            "WFWorkflowInputContentItemClasses": [],
            "WFWorkflowOutputContentItemClasses": [],
            "WFWorkflowTypes": [],
            "WFWorkflowHasShortcutInputVariables": False,
            "WFQuickActionSurfaces": [],
        }


def now_playing(s):
    s.say(s.request("GET", "/v1/status"))
    art = s.request("GET", "/v1/artwork")
    s.add("previewdocument", {"WFInput": art.attachment()})


def transport(path):
    return lambda s: s.say(s.request("POST", path))


def play_spoken(s):
    said = s.ask("要播什麼？")
    s.say(s.request("POST", "/v1/play/search", [("q", said, TEXT)]))


def find_with_covers(s):
    said = s.ask("搜尋什麼？")
    q = s.add("urlencode", {"WFInput": said.attachment(), "WFEncodeMode": "Encode"}, "URL Encoded Text")
    url = text(s.base + "/v1/search?type=songs&format=vcard&q=", q)
    cards = s.request("GET", None, url=url)
    named = s.add("setitemname", {"WFInput": cards.attachment(), "WFName": "結果.vcf"}, "Renamed Item")
    people = s.add("detect.contacts", {"WFInput": named.attachment()}, "Contacts")
    chosen = s.choose(people, "播放哪一首？")
    note = s.add(
        "properties.contacts",
        {"WFInput": chosen.attachment(), "WFContentItemPropertyName": "Notes"},
        "Notes",
    )
    s.say(s.request("POST", "/v1/play/pick", [("id", note, TEXT)]))


def find_plain(s):
    said = s.ask("搜尋什麼？")
    q = s.add("urlencode", {"WFInput": said.attachment(), "WFEncodeMode": "Encode"}, "URL Encoded Text")
    found = s.request("GET", None, url=text(s.base + "/v1/search?q=", q))
    choices = s.value(found, "choices")
    chosen = s.choose(choices, "播放哪一個？")
    picked = s.value(choices, text(chosen))
    s.say(s.request("POST", "/v1/play/pick", [("id", picked, TEXT)]))


def pick_from_queue(s):
    queue = s.request("GET", "/v1/queue")
    choices = s.value(queue, "choices")
    chosen = s.choose(choices, "跳到哪一首？")
    index = s.value(choices, text(chosen))
    s.say(s.request("POST", "/v1/queue/jump", [("index", index, NUMBER)]))


def mode(key, value):
    return lambda s: s.say(s.request("POST", "/v1/mode", [(key, value, TEXT)]))


def volume(change):
    return lambda s: s.say(s.request("POST", "/v1/volume", [("change", change, NUMBER)]))


SHORTCUTS = {
    "電腦在播什麼": now_playing,
    "電腦下一首": transport("/v1/next"),
    "電腦上一首": transport("/v1/previous"),
    "電腦暫停": transport("/v1/pause"),
    "電腦繼續": transport("/v1/play"),
    "電腦播放暫停": transport("/v1/toggle"),
    "電腦播放": play_spoken,
    "電腦找歌": find_with_covers,
    "電腦搜尋": find_plain,
    "電腦播放佇列": pick_from_queue,
    "電腦隨機播放": mode("shuffle", "toggle"),
    "電腦重複播放": mode("repeat", "next"),
    "電腦自動播放": mode("autoplay", "toggle"),
    "電腦大聲一點": volume("10"),
    "電腦小聲一點": volume("-10"),
}


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--host", default=socket.gethostname() + ".local")
    parser.add_argument("--port", type=int, default=7789)
    parser.add_argument("--token", help="default: ask slipmat-remote --show-token")
    parser.add_argument("--out", default=str(pathlib.Path.home() / "Slipmat-Shortcuts"))
    args = parser.parse_args()

    token = args.token
    if not token:
        try:
            token = subprocess.run(
                ["slipmat-remote", "--show-token"], capture_output=True, text=True, check=True
            ).stdout.strip()
        except (OSError, subprocess.CalledProcessError) as err:
            sys.exit(f"no token: {err}. Install slipmat-remote or pass --token.")
    if not re.fullmatch(r"[0-9a-f]{48}", token):
        sys.exit("that is not a remote token: expected 48 hex characters.")

    out = pathlib.Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    base = f"http://{args.host}:{args.port}"
    for name, build in SHORTCUTS.items():
        shortcut = Shortcut(base, token)
        build(shortcut)
        with open(out / f"{name}.shortcut", "wb") as f:
            plistlib.dump(shortcut.plist(), f, fmt=plistlib.FMT_BINARY)
    print(f"wrote {len(SHORTCUTS)} shortcuts for {base} to {out}")
    print("They contain your remote token: keep them off anything public.")


if __name__ == "__main__":
    main()
