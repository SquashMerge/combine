"""What this tool asks of Apple's `simctl`, always for one device by its full ID and never for `booted` or `all`.

A copy's device is in a device set of its own, a folder in the copy's root. A call that names the set reaches no
device outside it, whatever ID or name that has, and the lists of Xcode and its Device Hub don't show what is in it.

Nothing here changes `xcode-select`: each call gets its own DEVELOPER_DIR.
"""

import json
import os
import plistlib
import re
import subprocess
import time

XCODE = "/Applications/Xcode.app/Contents/Developer"
SIMCTL = ("/usr/bin/xcrun", "simctl")
LIST = 60  # seconds for a call that only asks
SET = "devices"  # in the root
LOGS = "~/Library/Logs/CoreSimulator"  # a folder for each device, which `simctl delete` leaves
POLL = 0.1


class Failed(Exception):
    """`simctl` didn't do it."""


def environment(given=None):
    """What a call gets of the caller's environment: none of its keys, and nothing named SIMCTL_CHILD_."""
    given = os.environ if given is None else given
    known = {name: given[name] for name in ("HOME", "LANG", "LOGNAME", "PATH", "TMPDIR", "USER") if name in given}
    return {**known, "DEVELOPER_DIR": given.get("DEVELOPER_DIR") or XCODE}


def set_of(root):
    return os.path.join(root, SET)


def in_set(simctl, root):
    """`simctl` for the devices of this copy and no others."""
    return [*simctl, "--set", set_of(root)]


def is_id(text):
    return isinstance(text, str) and re.fullmatch(r"[0-9A-F]{8}(-[0-9A-F]{4}){3}-[0-9A-F]{12}", text) is not None


def ask(simctl, *args, limit=LIST, holds=()):
    """What a short call says. It has the open files `holds` for as long as it runs."""
    try:
        done = subprocess.run(
            [*simctl, *args], env=environment(), stdin=subprocess.DEVNULL, capture_output=True, text=True, errors="replace", timeout=limit, pass_fds=holds,
        )
    except (OSError, subprocess.TimeoutExpired) as error:
        raise Failed("simctl %s: %s" % (args[0], error)) from error
    if done.returncode:
        raise Failed("simctl %s failed (%d): %s" % (args[0], done.returncode, done.stderr.strip()[-500:]))
    return done.stdout


def listing(simctl, *what, holds=()):
    try:
        return json.loads(ask(simctl, "list", "-j", *what, holds=holds))
    except ValueError as error:
        raise Failed("simctl list: %s" % error) from error


def devices(simctl, holds=()):
    """Each device there is: ID to name and state."""
    try:
        found = listing(simctl, "devices", holds=holds)["devices"].values()
        return {device["udid"]: (device["name"], device["state"]) for of_one in found for device in of_one}
    except (KeyError, TypeError, AttributeError) as error:
        raise Failed("simctl list: no list of devices") from error


def version(runtime):
    return [int(part) for part in re.findall(r"\d+", runtime["version"])]


def kinds(simctl):
    """The devices that can be made: name to the IDs of its kind and of the newest iOS for it, and its scale."""
    found = {}
    runtimes = [it for it in listing(simctl, "runtimes")["runtimes"] if it.get("isAvailable") and it.get("platform") == "iOS"]
    for runtime in sorted(runtimes, key=version):
        for kind in runtime["supportedDeviceTypes"]:
            found[kind["name"]] = {
                "kind": kind["identifier"], "runtime": runtime["identifier"], "ios": runtime["version"], "scale": scale(kind["bundlePath"]),
            }
    return found


def scale(bundle):
    """Pixels for each point on a device's screen."""
    try:
        with open(os.path.join(bundle, "Contents/Resources/capabilities.plist"), "rb") as file:
            facts = plistlib.load(file)
        return int(facts.get("capabilities", facts)["ScreenDimensionsCapability"]["main-screen-scale"])
    except (OSError, ValueError, KeyError, TypeError, AttributeError):
        return 3


def until(what, limit):
    end = time.monotonic() + limit
    while not what():
        if time.monotonic() >= end:
            return False
        time.sleep(POLL)
    return True
