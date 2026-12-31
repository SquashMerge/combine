"""Builds what a private copy of the app runs, from this checkout as it is, and says what was built.

It builds the web page, the app's test program, `combine`, and `combined` with test-support, which looks
for no herdr-core by itself. All is a debug build, in the checkout's own target folder. What came out is
put aside in TARGET/app-copy/, since the next `cargo` run may build a program of the same name
differently. A start takes only that, and only if it was built from exactly the files that are there now.

It is heavy work, so it waits in line for the shared lease where there is one: the first build as a
medium job, a later one as a small one. A start waits for nothing.
"""

import contextlib
import fcntl
import hashlib
import json
import os
import shutil
import stat
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(os.path.dirname(HERE))
LEASE = "~/projects/squashmerge/trellis-evidence/heavy-lock"
RECORD = "build.json"
LOCKFILE = ".combine-lockfile"  # in node_modules: the hash of the lockfile its packages are of
PROGRAMS = (
    ("combined", "combined", ["build", "-p", "combined", "--features", "test-support", "--bin", "combined"]),
    # By its folder: another package has the name `combine` too.
    ("combine", "combine", ["build", "--manifest-path", "crates/combine/Cargo.toml", "--bin", "combine"]),
    ("app", "app_copy", ["test", "-p", "combine-app", "--test", "app_copy", "--no-run"]),
)
PARTS = ("page", *(part for part, _, _ in PROGRAMS))


class NotThere(Exception):
    """There is no build a copy may be made of."""

    def __init__(self, state, why):
        super().__init__(why)
        self.state = state


class Failed(Exception):
    """A step of the build failed. It has said why."""


def target(repo):
    """The checkout's own target folder, as tools/verify has it."""
    if os.environ.get("CARGO_TARGET_DIR"):
        return os.environ["CARGO_TARGET_DIR"]
    shared = os.path.expanduser("~/projects/squashmerge/combine-targets")
    if not os.path.isdir(shared):
        shared = os.path.join(os.path.dirname(repo), "combine-targets")
    folder = os.environ.get("COMBINE_TARGETS") or shared
    name = os.path.basename(repo)
    if "/.factory-sandboxes/" in repo:
        name = "factory-" + name
    return os.path.join(folder, name)


def git(repo, *args):
    return subprocess.run(["git", "-C", repo, *args], stdout=subprocess.PIPE, check=True).stdout


def sources(repo):
    """One name for all files of the checkout as they are now, also for those git doesn't know yet."""
    names = git(repo, "ls-files", "-z", "--cached", "--others", "--exclude-standard").split(b"\0")
    whole = hashlib.sha256()
    for name in sorted(set(names) - {b""}):
        path = os.path.join(os.fsencode(repo), name)
        try:
            mode = os.lstat(path).st_mode
            if stat.S_ISLNK(mode):
                content = os.readlink(path)
            elif stat.S_ISREG(mode):
                with open(path, "rb") as file:
                    content = file.read()
            else:
                continue  # Another checkout in this one.
        except FileNotFoundError:
            continue  # Deleted, and not yet for git.
        whole.update(b"%s\0%o\0%s\0" % (name, mode, hashlib.sha256(content).digest()))
    return whole.hexdigest()


def commit(repo):
    said = git(repo, "rev-parse", "HEAD").decode().strip()
    return {"commit": said, "dirty": bool(git(repo, "status", "--porcelain"))}


@contextlib.contextmanager
def locked(folder, how):
    os.makedirs(folder, exist_ok=True)
    lock = os.open(os.path.join(folder, "app-copy.lock"), os.O_RDWR | os.O_CREAT | os.O_CLOEXEC, 0o600)
    try:
        fcntl.flock(lock, how)
        yield
    finally:
        os.close(lock)


def record(folder):
    try:
        with open(os.path.join(folder, "app-copy", RECORD), encoding="utf-8") as file:
            return json.load(file)
    except (FileNotFoundError, ValueError):
        return None


@contextlib.contextmanager
def finished(repo=REPO):
    """The paths of a finished build of exactly these files, and what it is. No build changes them
    before the `with` ends. Raises NotThere, also at the end of the `with` when a file changed meanwhile:
    what was made of the build then isn't of these files. Waits for a build that is under way."""
    folder = target(repo)
    with locked(folder, fcntl.LOCK_SH):
        built = record(folder)
        if built is None:
            raise NotThere("not built", "nothing was built here yet")
        if built["sources"] != sources(repo):
            raise NotThere("stale", "files changed since the last build")
        parts = {name: os.path.join(folder, "app-copy", name) for name in PARTS}
        try:
            found = {name: digest(path) for name, path in parts.items()}
        except OSError as error:
            found = str(error)
        if found != built.get("parts"):
            raise NotThere("not built", "what was built has changed since: build again")
        yield parts, {"commit": built["commit"], "dirty": built["dirty"]}
        if built["sources"] != sources(repo):
            raise NotThere("stale", "files changed while the copy was made")


def run(command, repo, folder, **more):
    # What the steps say goes to the one who waits; this one's own answer is on stdout.
    env = {**os.environ, "CARGO_TARGET_DIR": folder}
    done = subprocess.run(command, cwd=repo, env=env, stdin=subprocess.DEVNULL, **{"stdout": sys.stderr, **more})
    if done.returncode:
        raise Failed("%s failed (%d)" % (" ".join(command), done.returncode))
    return done


def program(repo, folder, name, cargo):
    """The file that cargo says it built, not the newest one of that name."""
    command = ["cargo", *cargo, "--locked", "--message-format=json-render-diagnostics"]
    said = run(command, repo, folder, stdout=subprocess.PIPE).stdout
    found = set()
    for line in said.splitlines():
        with contextlib.suppress(ValueError):
            message = json.loads(line)
            if message.get("reason") == "compiler-artifact" and message["target"]["name"] == name:
                found.add(message.get("executable"))
    found.discard(None)
    if len(found) != 1:
        raise Failed("cargo names %d programs %s" % (len(found), name))
    return found.pop()


def install(web, repo, folder):
    """Installs the packages of the lockfile, unless those that are there are noted as its. `npm ci`
    begins by deleting the folder, and the note with it, whoever runs it. Any install writes npm's own
    list of what is there, so the note has that too."""
    noted = os.path.join(web, "node_modules", LOCKFILE)

    def note():
        return "%s %s" % (digest(os.path.join(web, "package-lock.json")), digest(os.path.join(web, "node_modules", ".package-lock.json")))

    with contextlib.suppress(FileNotFoundError), open(noted, encoding="utf-8") as file:
        if file.read() == note():
            return
    before = digest(os.path.join(web, "package-lock.json"))
    run(["npm", "ci", "--prefix", web, "--ignore-scripts"], repo, folder)
    if note().startswith(before):
        with open(noted, "w", encoding="utf-8") as file:
            file.write(note())


def digest(path):
    """One name for what is in a file, or in a folder and all below it."""
    whole = hashlib.sha256()
    if os.path.isdir(path):
        for name in sorted(os.listdir(path)):
            whole.update(b"%s\0%s\0" % (os.fsencode(name), digest(os.path.join(path, name)).encode()))
    else:
        with open(path, "rb") as file:
            while piece := file.read(1 << 20):
                whole.update(piece)
    return whole.hexdigest()


def page(repo, folder, out):
    """Builds the web part, always: a page that is left over may be of other files. And into a folder of
    this build, since any other build of the page may write app/web/dist meanwhile."""
    web = os.path.join(repo, "app", "web")
    install(web, repo, folder)
    run(["npm", "--prefix", web, "run", "build", "--", "--outDir", os.path.abspath(out), "--emptyOutDir"], repo, folder)


def build(repo=REPO):
    folder = target(repo)
    with locked(folder, fcntl.LOCK_EX):
        began, before = time.monotonic(), sources(repo)
        aside, new = os.path.join(folder, "app-copy"), os.path.join(folder, "app-copy.new")
        shutil.rmtree(new, ignore_errors=True)
        os.mkdir(new)
        page(repo, folder, os.path.join(new, "page"))
        for part, name, cargo in PROGRAMS:
            # At once, since another build may put its own there.
            subprocess.run(["/bin/cp", "-c", program(repo, folder, name, cargo), os.path.join(new, part)], check=True)
        if sources(repo) != before:
            raise Failed("files changed while it was built: build again")
        said = {**commit(repo), "sources": before, "parts": {name: digest(os.path.join(new, name)) for name in PARTS}}
        with open(os.path.join(new, RECORD), "x", encoding="utf-8") as file:
            json.dump(said, file)
        shutil.rmtree(aside, ignore_errors=True)
        os.rename(new, aside)
        return {"state": "built", "commit": said["commit"], "dirty": said["dirty"], "seconds": round(time.monotonic() - began)}


def lease(repo=REPO):
    """The wrapper that waits in line, or None when none is needed."""
    if os.environ.get("MIMIR_HEAVY_LOCK_HELD"):
        return None
    size = "medium" if record(target(repo)) is None else "small"
    wrapper = os.path.expanduser("%s/heavy-%s.sh" % (LEASE, size))
    return wrapper if os.access(wrapper, os.X_OK) else None


def main():
    wrapper = lease()
    if wrapper is not None:
        os.environ.setdefault("MIMIR_HEAVY_LABEL", "combine app copy build")
        os.execv(wrapper, [wrapper, sys.executable, "-I", "-B", os.path.abspath(__file__)])
    try:
        print(json.dumps(build(), indent=2))
    except (Failed, subprocess.CalledProcessError) as why:
        print(json.dumps({"state": "failed", "why": str(why)}, indent=2))
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
