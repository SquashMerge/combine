//! The one place that starts programs. Each has a limit and holds the test's lock through its
//! standard input, so a lock that is free says that every call is over, also when the helper was
//! killed. Nobody ever unlocks it: that would end it for all who hold it. They only close it.
//!
//! A call is the head of a process group of its own, since `xcrun` may start another program. The
//! group is ended with `/bin/kill`, while its head isn't waited for yet, so the number is still its.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(20);
/// How long a call that is never ended may still take once it should be broken off.
const GRACE: Duration = Duration::from_secs(10);
/// The most that is read of what a call printed.
const SAID_MAX: u64 = 8 << 20;
/// Writes a line to the test's log. Nothing depends on whether anybody can read it: `eprintln!` would end
/// the helper where its standard error is gone, before it has cleaned up.
pub fn note(words: fmt::Arguments<'_>) {
    let _ = writeln!(io::stderr(), "combine-try: {words}");
}

const KILL: &str = "/bin/kill";

/// Apple's programs, each by its full path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Program {
    XcodeSelect,
    Xcodebuild,
    Xcrun,
    Sips,
    Ps,
    Df,
    #[cfg(test)]
    Sh,
}

impl Program {
    fn path(self) -> PathBuf {
        let (path, name) = match self {
            Program::XcodeSelect => ("/usr/bin/xcode-select", "xcode-select"),
            Program::Xcodebuild => ("/usr/bin/xcodebuild", "xcodebuild"),
            Program::Xcrun => ("/usr/bin/xcrun", "xcrun"),
            Program::Sips => ("/usr/bin/sips", "sips"),
            Program::Ps => return PathBuf::from("/bin/ps"),
            Program::Df => ("/bin/df", "df"),
            #[cfg(test)]
            Program::Sh => return PathBuf::from("/bin/sh"),
        };
        tools().map_or_else(|| PathBuf::from(path), |tools| tools.join(name))
    }
}

/// The stand-ins of a test.
#[cfg(feature = "test-support")]
pub fn tools() -> Option<PathBuf> {
    std::env::var_os("COMBINE_TRY_TOOLS").map(PathBuf::from)
}

#[cfg(not(feature = "test-support"))]
pub fn tools() -> Option<PathBuf> {
    None
}

/// A call's limit, or the shorter one of a test.
fn limit(call: &Call<'_>) -> Duration {
    #[cfg(feature = "test-support")]
    if let Some(most) = std::env::var("COMBINE_TRY_CALL_MS")
        .ok()
        .and_then(|ms| ms.parse().ok())
    {
        return call.limit.min(Duration::from_millis(most));
    }
    call.limit
}

/// Why a call has no answer.
#[derive(Debug)]
pub enum Unanswered {
    /// It said no, with its exit code and its words.
    Failed {
        code: Option<i32>,
        words: String,
    },
    TooLong,
    /// Somebody asked to break it off.
    BrokenOff,
    Io(io::Error),
}

impl From<io::Error> for Unanswered {
    fn from(error: io::Error) -> Self {
        Unanswered::Io(error)
    }
}

/// How a call is made.
pub struct Call<'a> {
    pub program: Program,
    pub args: Vec<OsString>,
    pub developer: Option<&'a Path>,
    pub limit: Duration,
    /// Where its words go, in a folder of the test.
    pub words: &'a Path,
    /// A file that gets what it prints and stays. Such a call is never ended, not at its limit and not
    /// when it should be broken off: it goes on alone and holds the lock until it is over.
    pub kept: Option<&'a Path>,
}

/// Makes calls for one test.
pub struct Runner {
    lock: File,
    calls: u64,
}

impl Runner {
    pub fn new(lock: File) -> Runner {
        Runner { lock, calls: 0 }
    }

    /// Waits for what a call prints. `break_off` is asked all the while.
    pub fn call(
        &mut self,
        call: &Call<'_>,
        break_off: &mut dyn FnMut() -> bool,
    ) -> Result<String, Unanswered> {
        self.calls += 1;
        let name = |what: &str| call.words.join(format!("call-{}.{what}", self.calls));
        let (out, err) = (
            call.kept.map_or_else(|| name("out"), Path::to_path_buf),
            name("err"),
        );
        let clear = || {
            if call.kept.is_none() {
                let _ = fs::remove_file(&out);
            }
            let _ = fs::remove_file(&err);
        };
        // The helper that was here before may have been killed in a call of the same number.
        clear();
        let result = self.make(call, &out, &err, break_off);
        // A call that goes on alone keeps writing.
        let goes_on = matches!(result, Err(Unanswered::TooLong | Unanswered::BrokenOff));
        if call.kept.is_none() || !goes_on {
            clear();
        }
        result
    }

    fn make(
        &self,
        call: &Call<'_>,
        out: &Path,
        err: &Path,
        break_off: &mut dyn FnMut() -> bool,
    ) -> Result<String, Unanswered> {
        if call.kept.is_none() && break_off() {
            return Err(Unanswered::BrokenOff);
        }
        let new = |path: &Path| OpenOptions::new().write(true).create_new(true).open(path);
        let mut command = Command::new(call.program.path());
        command
            .args(&call.args)
            .stdin(Stdio::from(self.lock.try_clone()?))
            .stdout(Stdio::from(new(out)?))
            .stderr(Stdio::from(new(err)?))
            .current_dir("/")
            .process_group(0);
        // Nothing of ours goes to an app: `simctl` hands on what is named SIMCTL_CHILD_.
        command.env_remove("DEVELOPER_DIR");
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("SIMCTL_") {
                command.env_remove(key);
            }
        }
        if let Some(developer) = call.developer {
            command.env("DEVELOPER_DIR", developer);
        }
        let mut child = command.spawn()?;
        let mut end = Instant::now() + limit(call);
        let mut is_broken_off = false;
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if !is_broken_off && break_off() {
                is_broken_off = true;
                let grace = call.kept.map_or(Duration::ZERO, |_| GRACE);
                end = end.min(Instant::now() + grace);
            }
            if Instant::now() < end {
                thread::sleep(POLL);
                continue;
            }
            let why = if is_broken_off {
                Unanswered::BrokenOff
            } else {
                Unanswered::TooLong
            };
            if call.kept.is_none() {
                end_group(&mut child);
            }
            return Err(why);
        };
        if status.success() {
            Ok(read(out)?)
        } else {
            Err(Unanswered::Failed {
                code: status.code(),
                words: read(err)?,
            })
        }
    }
}

/// Ends a call and all it started.
fn end_group(child: &mut Child) {
    let group = format!("-{}", child.id());
    let told = Command::new(KILL)
        .args([OsStr::new("-KILL"), OsStr::new("--"), OsStr::new(&group)])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if !told.is_ok_and(|status| status.success()) {
        let _ = child.kill();
    }
    let _ = child.wait();
}

fn read(path: &Path) -> io::Result<String> {
    let mut bytes = Vec::new();
    File::open(path)?.take(SAID_MAX).read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder with a held lock in it.
    fn scene(name: &str) -> (PathBuf, File) {
        let dir =
            std::env::temp_dir().join(format!("combine-try-run-{name}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let lock = File::create(dir.join("lock")).unwrap();
        lock.try_lock().unwrap();
        (dir, lock)
    }

    fn is_free(dir: &Path) -> bool {
        File::open(dir.join("lock")).unwrap().try_lock().is_ok()
    }

    fn until(what: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !what() {
            assert!(Instant::now() < end, "it took too long");
            thread::sleep(POLL);
        }
    }

    fn call<'a>(dir: &'a Path, script: &str, limit: u64, kept: Option<&'a Path>) -> Call<'a> {
        let args = vec!["-c".into(), script.into()];
        Call {
            program: Program::Sh,
            args,
            developer: None,
            limit: Duration::from_millis(limit),
            words: dir,
            kept,
        }
    }

    #[test]
    fn a_call_is_ended_with_all_it_started() {
        let (dir, lock) = scene("group");
        let mut runner = Runner::new(lock);
        // What it starts holds the lock as well, so a lock that is free says that it is gone too.
        let call = call(&dir, "sleep 300 <&0 & wait", 500, None);
        assert!(matches!(
            runner.call(&call, &mut || false),
            Err(Unanswered::TooLong)
        ));
        drop(runner);
        until(|| is_free(&dir));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_kept_call_goes_on_and_holds_the_lock() {
        let (dir, lock) = scene("kept");
        let (made, go) = (dir.join("made"), dir.join("go"));
        let mut runner = Runner::new(lock);
        // One that is over soon is waited for, so that it can be cleaned up after.
        let soon = call(&dir, "sleep 0.3; echo soon", 20_000, Some(&made));
        assert_eq!(runner.call(&soon, &mut || true).unwrap(), "soon\n");
        fs::remove_file(&made).unwrap();
        let script = format!(
            "until [ -e '{}' ]; do sleep 0.05; done; echo done",
            go.display()
        );
        let call = call(&dir, &script, 200, Some(&made));
        assert!(matches!(
            runner.call(&call, &mut || false),
            Err(Unanswered::TooLong)
        ));
        drop(runner);
        assert!(!is_free(&dir));
        fs::write(go, "").unwrap();
        until(|| is_free(&dir));
        assert_eq!(fs::read_to_string(&made).unwrap(), "done\n");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_call_says_what_it_printed_or_why_not() {
        let (dir, lock) = scene("says");
        let mut runner = Runner::new(lock);
        assert_eq!(
            runner
                .call(&call(&dir, "echo yes", 20_000, None), &mut || false)
                .unwrap(),
            "yes\n"
        );
        let no = runner.call(
            &call(&dir, "echo no >&2; exit 3", 20_000, None),
            &mut || false,
        );
        assert!(matches!(no, Err(Unanswered::Failed { code: Some(3), words }) if words == "no\n"));
        let broken = runner.call(&call(&dir, "sleep 300", 20_000, None), &mut || true);
        assert!(matches!(broken, Err(Unanswered::BrokenOff)));
        assert_eq!(
            fs::read_dir(&dir).unwrap().count(),
            1,
            "only the lock stays"
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
