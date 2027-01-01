"""The steps an agent gives, as `page_act` takes them, in the form the app's page driver has them.

Only what they are called differs. The app checks the values itself.
"""

PLACE = ("control", "on", "x", "y")
# The fields of each kind of step, and those it can't do without.
KINDS = {
    "click": (PLACE, ()),
    "type": (("text", "clear", *PLACE), ("text",)),
    "key": (("key",), ("key",)),
    "scroll": (("dx", "dy", *PLACE), ()),
    "choose": (("value", "control", "on"), ("value",)),
    "wait": (("ms", "text"), ()),
}
TEXT_WAIT_MS = 5000


class Wrong(Exception):
    """A step nobody could do."""


def place(step):
    """Where a step is done, or None when it names no place."""
    named = {name: step[name] for name in PLACE if name in step}
    if not named:
        return None
    if set(named) == {"control"}:
        return named
    if set(named) == {"on"}:
        return {"text": named["on"]}
    if set(named) == {"x", "y"}:
        return named
    raise Wrong("name one place: control, on, or x and y")


def step(given):
    if not isinstance(given, dict) or given.get("do") not in KINDS:
        raise Wrong("do must be one of %s" % ", ".join(KINDS))
    kind = given["do"]
    fields, needed = KINDS[kind]
    for name in given:
        if name != "do" and name not in fields:
            raise Wrong("%s has no use for %s" % (kind, name))
    for name in needed:
        if name not in given:
            raise Wrong("%s needs %s" % (kind, name))
    at = place(given)
    if at is None and kind in ("click", "choose"):
        raise Wrong("%s needs a place" % kind)
    if kind == "click":
        return {"type": kind, "at": at}
    if kind == "type":
        return {"type": kind, "text": given["text"], "at": at, "clear": given.get("clear", False)}
    if kind == "key":
        return {"type": kind, "key": given["key"]}
    if kind == "scroll":
        if "dx" not in given and "dy" not in given:
            raise Wrong("scroll needs dy or dx")
        return {"type": kind, "dx": given.get("dx", 0), "dy": given.get("dy", 0), "at": at}
    if kind == "choose":
        return {"type": kind, "at": at, "value": given["value"]}
    if "ms" not in given and not given.get("text"):
        raise Wrong("wait needs ms, or the text to wait for")
    return {"type": kind, "ms": given.get("ms", TEXT_WAIT_MS), "text": given.get("text")}


def steps(given):
    if not isinstance(given, list) or not given:
        raise Wrong("the steps are a JSON list of at least one")
    made = []
    for number, one in enumerate(given, 1):
        try:
            made.append(step(one))
        except Wrong as why:
            raise Wrong("step %d: %s" % (number, why)) from None
    return made
