"""Housekeeping for the live Discord tests in CI. Touches only messages the
bot itself posted.

    discord.py clear CHANNEL          delete every message the bot posted
    discord.py wait-day-old CHANNEL   wait until the bot's oldest upload is
                                      over a day old, so its download links
                                      have expired
    discord.py count CHANNEL          how many of the bot's messages hold a
                                      Chunk (an attachment not named
                                      zenkumo-...)
    discord.py pins CHANNEL           how many messages are pinned

The bot token comes from ZENKUMO_DISCORD_TOKEN. ZENKUMO_DISCORD_API, when
set, points it at a fake Discord instead.
"""

import json
import os
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

API = os.environ.get("ZENKUMO_DISCORD_API") or "https://discord.com/api/v10"
# Snowflake IDs count milliseconds from 2015-01-01.
DISCORD_EPOCH_MS = 1420070400000
# Download links last a day; a little more makes sure they have expired.
DAY_OLD = 24 * 3600 + 10 * 60
# The longest wait for an upload that is not yet a day old.
MAX_WAIT = 3 * 3600


def call(method, path):
    request = urllib.request.Request(
        API + path,
        method=method,
        headers={
            "Authorization": "Bot " + os.environ["ZENKUMO_DISCORD_TOKEN"],
            "User-Agent": "DiscordBot (ci, 1)",
        },
    )
    while True:
        try:
            with urllib.request.urlopen(request) as response:
                body = response.read()
                return json.loads(body) if body else None
        except urllib.error.HTTPError as e:
            if e.code != 429:
                raise SystemExit(f"{method} {path}: Discord answered {e.code}: {e.read()!r}")
            time.sleep(float(json.loads(e.read()).get("retry_after", 1)) + 0.1)


def bot_messages(channel):
    """Every message the bot posted in the channel, newest first."""
    me = call("GET", "/users/@me")["id"]
    before = ""
    while True:
        page = call("GET", f"/channels/{channel}/messages?limit=100{before}")
        if not page:
            return
        for message in page:
            if message["author"]["id"] == me:
                yield message
        before = "&before=" + page[-1]["id"]


def clear(channel):
    doomed = [m["id"] for m in bot_messages(channel)]
    for message in doomed:
        call("DELETE", f"/channels/{channel}/messages/{message}")
    print(f"deleted {len(doomed)} bot messages")


def count(channel):
    print(
        sum(
            1
            for m in bot_messages(channel)
            if any(not a["filename"].startswith("zenkumo-") for a in m.get("attachments", []))
        )
    )


def pins(channel):
    n, before = 0, ""
    while True:
        page = call("GET", f"/channels/{channel}/messages/pins?limit=50{before}")
        n += len(page["items"])
        if not page.get("has_more") or not page["items"]:
            break
        before = "&before=" + urllib.parse.quote(page["items"][-1]["pinned_at"])
    print(n)


def age_seconds(message_id):
    posted_ms = (int(message_id) >> 22) + DISCORD_EPOCH_MS
    return time.time() - posted_ms / 1000


def wait_day_old(channel):
    uploads = [m["id"] for m in bot_messages(channel) if m.get("attachments")]
    if not uploads:
        raise SystemExit("nothing uploaded yet: run the workflow with day=start first")
    age = age_seconds(uploads[-1])
    gap = DAY_OLD - age
    if gap > MAX_WAIT:
        raise SystemExit(f"oldest upload is only {age / 3600:.2f}h old")
    print(f"oldest upload is {age / 3600:.2f}h old")
    if gap > 0:
        print(f"waiting {gap / 60:.0f} min for its links to expire")
        time.sleep(gap)


if __name__ == "__main__":
    commands = {"clear": clear, "wait-day-old": wait_day_old, "count": count, "pins": pins}
    if len(sys.argv) != 3 or sys.argv[1] not in commands:
        raise SystemExit(__doc__)
    commands[sys.argv[1]](sys.argv[2])
