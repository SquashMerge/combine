"""What Combine and its web pages take: each process's share of memory (PSS), in MB."""
import pathlib

total = 0
for status in sorted(pathlib.Path("/proc").glob("[0-9]*/status"), key=lambda p: int(p.parent.name)):
    try:
        name = (status.parent / "cmdline").read_bytes().split(b"\0")[0].decode().rsplit("/", 1)[-1]
        if not name.startswith(("WebKit", "combine", "herdr-core")):
            continue
        for line in (status.parent / "smaps_rollup").read_text().splitlines():
            if line.startswith("Pss:"):
                mb = int(line.split()[1]) / 1024
                total += mb
                print(f"{mb:7.0f}  {name}  {status.parent.name}")
    except OSError:
        pass  # it ended
print(f"{total:7.0f}  together")
