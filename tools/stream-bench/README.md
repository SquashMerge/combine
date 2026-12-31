# What charts and tables that a stream updates cost (#613)

    cargo build --locked --release -p combined -p combine@<version>   # a medium job
    sh tools/stream-bench/stream-bench [seconds] [samples]            # takes the large lease itself

It starts an isolated herdr-core (the lane's keeper and rules) and a daemon of its own, installs a made-up plugin, and watches its panels over `combined connect`, as the app does. Three spaces, one after the other:

- `idle`: no panels, for the echo to compare with;
- `usual`: eight charts of 2 series and two tables of 100 rows, each updated once a second;
- `full`: 16 panels, each updated twice a second with as many records as the daemon takes (64,512 bytes).

For each it prints the daemon's CPU time as a share of one core (`ps`), the bytes and updates a second the client read, the time from a keystroke to its echo (`tools/latency`), and how many large updates came between the two. It exits 1 unless all of this holds:

- every panel was updated while it measured, `usual` 9 times a second in all, and `full` with 470,000 bytes/s, near the daemon's limit of 512 KiB/s;
- `usual` takes under 5 % of a core and 40,000 bytes/s;
- with `full`, no echo waits behind more than one large update, and at p50 and p95 an echo comes at most one flush (16 ms) and one large update later than with `idle`. That update's time is measured once, with one panel alone before the load, and counts as 5 ms at most.

The design says "no more than one 64 KiB frame later than with none". That is one frame *ahead of the echo*, not the frame's transfer time alone: the daemon flushes a connection at most every 16 ms, so an echo behind an update goes in the next flush.

Keystrokes come at random moments, independent of the updates. A measurement that the small lane overlapped doesn't count: look for `heavy.lock.small.lease*` before and after.

## Drawing

How long the app takes to draw is measured in a real WebKit, on the manual page `app/web/test/manual/streams.html?bench`: 12 charts of 1,000 points and 4 tables of 200 rows, each updated twice a second. Open it, wait 30 s, and read `window.drawings`: the milliseconds of each drawing with its layout. 95 % should be under 8 ms.
