//! The executable's strict stdio launcher. Policy and session ownership are in the library.

use combined::ports::{McpProcess, McpProcessLaunch, McpProcessSpawner, McpSpawnFailure};

pub(super) struct ProcessMcpSpawner;

impl McpProcessSpawner for ProcessMcpSpawner {
    fn spawn(&self, launch: McpProcessLaunch<'_>) -> Result<McpProcess, McpSpawnFailure> {
        #[cfg(target_os = "macos")]
        return darwin::spawn(launch).map_err(|error| {
            if error.raw_os_error() == Some(libc::ENOEXEC) {
                McpSpawnFailure::ExecutableFormat
            } else {
                McpSpawnFailure::Failed
            }
        });

        #[cfg(not(target_os = "macos"))]
        {
            let _ = launch;
            Err(McpSpawnFailure::Unsupported)
        }
    }
}

#[cfg(target_os = "macos")]
mod darwin {
    use std::ffi::{c_char, c_int, CString};
    use std::io;
    use std::mem::{self, MaybeUninit};
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStrExt;
    use std::ptr;

    use combined::ports::McpProcessGroup;

    use super::{McpProcess, McpProcessLaunch};

    const IN: c_int = libc::STDIN_FILENO;
    const OUT: c_int = libc::STDOUT_FILENO;
    const ERR: c_int = libc::STDERR_FILENO;
    type AddChdir =
        unsafe extern "C" fn(*mut libc::posix_spawn_file_actions_t, *const c_char) -> c_int;

    fn errno(result: c_int) -> io::Result<()> {
        if result == 0 {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(result))
        }
    }

    struct Actions(libc::posix_spawn_file_actions_t);
    struct Attr(libc::posix_spawnattr_t);

    impl Drop for Actions {
        fn drop(&mut self) {
            // SAFETY: This owns a successfully initialized actions object.
            unsafe { libc::posix_spawn_file_actions_destroy(&mut self.0) };
        }
    }

    impl Drop for Attr {
        fn drop(&mut self) {
            // SAFETY: This owns a successfully initialized attribute object.
            unsafe { libc::posix_spawnattr_destroy(&mut self.0) };
        }
    }

    pub(super) fn spawn(launch: McpProcessLaunch<'_>) -> io::Result<McpProcess> {
        // SAFETY: RTLD_DEFAULT searches already loaded libraries; the symbol's Darwin ABI
        // is AddChdir. A system without the symbol can still start the daemon.
        let symbol = unsafe {
            libc::dlsym(
                libc::RTLD_DEFAULT,
                c"posix_spawn_file_actions_addchdir_np".as_ptr(),
            )
        };
        if symbol.is_null() {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let chdir: AddChdir = unsafe { mem::transmute(symbol) };
        let program = CString::new(launch.program)?;
        let cwd = CString::new(launch.cwd)?;
        let args = launch
            .args
            .iter()
            .map(|arg| CString::new(arg.as_bytes()))
            .collect::<Result<Vec<_>, _>>()?;
        let env = launch
            .env
            .iter()
            .map(|(name, value)| {
                let mut pair = name.as_bytes().to_vec();
                pair.push(b'=');
                pair.extend_from_slice(value.as_bytes());
                CString::new(pair)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut argv = vec![program.as_ptr().cast_mut()];
        argv.extend(args.iter().map(|value| value.as_ptr().cast_mut()));
        argv.push(ptr::null_mut());
        let envp: Vec<_> = env
            .iter()
            .map(|pair| pair.as_ptr().cast_mut())
            .chain([ptr::null_mut()])
            .collect();
        let (child_in, stdin) = io::pipe()?;
        let (stdout, child_out) = io::pipe()?;
        let fds = [
            child_in.as_raw_fd(),
            child_out.as_raw_fd(),
            stdin.as_raw_fd(),
            stdout.as_raw_fd(),
        ];
        if fds.iter().any(|fd| *fd <= ERR) {
            return Err(io::Error::other("standard descriptor closed"));
        }

        let mut actions = MaybeUninit::uninit();
        let mut attr = MaybeUninit::uninit();
        // SAFETY: All initializers receive writable storage; initialized values alone get
        // owners. C strings and arrays remain alive through spawn. File actions refer only
        // to our owned close-on-exec pipes and the three standard descriptor numbers.
        let pid = unsafe {
            errno(libc::posix_spawn_file_actions_init(actions.as_mut_ptr()))?;
            let mut actions = Actions(actions.assume_init());
            errno(libc::posix_spawnattr_init(attr.as_mut_ptr()))?;
            let mut attr = Attr(attr.assume_init());
            errno(chdir(&mut actions.0, cwd.as_ptr()))?;
            errno(libc::posix_spawn_file_actions_adddup2(
                &mut actions.0,
                fds[0],
                IN,
            ))?;
            errno(libc::posix_spawn_file_actions_adddup2(
                &mut actions.0,
                fds[1],
                OUT,
            ))?;
            errno(libc::posix_spawn_file_actions_addopen(
                &mut actions.0,
                ERR,
                c"/dev/null".as_ptr(),
                libc::O_WRONLY,
                0,
            ))?;
            for fd in fds {
                errno(libc::posix_spawn_file_actions_addclose(&mut actions.0, fd))?;
            }
            errno(libc::posix_spawnattr_setpgroup(&mut attr.0, 0))?;
            errno(libc::posix_spawnattr_setflags(
                &mut attr.0,
                (libc::POSIX_SPAWN_SETPGROUP | libc::POSIX_SPAWN_CLOEXEC_DEFAULT) as _,
            ))?;
            let mut pid = 0;
            errno(libc::posix_spawn(
                &mut pid,
                program.as_ptr(),
                &actions.0,
                &attr.0,
                argv.as_ptr(),
                envp.as_ptr(),
            ))?;
            pid
        };
        Ok(McpProcess {
            stdin: stdin.into(),
            stdout: stdout.into(),
            group: Box::new(Group(Some(pid))),
        })
    }

    struct Group(Option<libc::pid_t>);

    impl Group {
        fn reap(&mut self) {
            if let Some(pid) = self.0.take() {
                // SAFETY: We alone own this child. Signal its group before the wait releases
                // the PID, including if the leader has already exited.
                unsafe { libc::kill(-pid, libc::SIGKILL) };
                loop {
                    if unsafe { libc::waitpid(pid, ptr::null_mut(), 0) } != -1
                        || io::Error::last_os_error().kind() != io::ErrorKind::Interrupted
                    {
                        break;
                    }
                }
            }
        }
    }

    impl McpProcessGroup for Group {
        fn has_exited(&mut self) -> bool {
            let Some(pid) = self.0 else { return true };
            // SAFETY: waitid writes a siginfo_t; WNOWAIT preserves ownership of the PID.
            unsafe {
                let mut info = mem::zeroed::<libc::siginfo_t>();
                let result = libc::waitid(
                    libc::P_PID,
                    pid as _,
                    &mut info,
                    libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
                );
                if result != 0 && io::Error::last_os_error().raw_os_error() == Some(libc::ECHILD) {
                    self.0 = None;
                    true
                } else {
                    result == 0 && info.si_pid() == pid
                }
            }
        }

        fn kill_and_reap(mut self: Box<Self>) {
            self.reap();
        }
    }

    impl Drop for Group {
        fn drop(&mut self) {
            self.reap();
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
    use tokio::net::unix::pipe::Receiver;

    use super::*;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("combine-spawn-{}-{name}", std::process::id()));
            fs::create_dir(&dir).unwrap();
            Self(dir.canonicalize().unwrap())
        }

        fn executable(&self, text: &str) -> PathBuf {
            let path = self.0.join("program");
            fs::write(&path, text).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
            path
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn as_str(path: &Path) -> &str {
        path.to_str().unwrap()
    }

    #[test]
    fn stdio_executable_shim_rejects_bare_text_without_running_it() {
        let scratch = Scratch::new("bare");
        let program = scratch.executable("printf 'ran' > marker\n");
        let result = ProcessMcpSpawner.spawn(McpProcessLaunch {
            program: as_str(&program),
            cwd: as_str(&scratch.0),
            args: &[],
            env: &BTreeMap::new(),
        });
        assert_eq!(result.err(), Some(McpSpawnFailure::ExecutableFormat));
        assert!(!scratch.0.join("marker").exists());
    }

    #[tokio::test]
    async fn stdio_executable_shim_runs_shebang_with_approved_inputs_and_reaps_group() {
        let scratch = Scratch::new("group");
        let program = scratch.executable(concat!(
            "#!/bin/sh\n",
            "read -r input\n",
            "printf 'cwd=%s\\narg=%s\\nenv=%s\\ninput=%s\\npid=%s\\n' \"$PWD\" \"$1\" \"$FIXTURE\" \"$input\" \"$$\"\n",
            "printf 'discard this\\n' >&2\n",
            "/bin/sleep 60 &\n",
            "printf 'descendant=%s\\n' \"$!\"\n",
            "exit 0\n",
        ));
        let env = BTreeMap::from([("FIXTURE".into(), "checked value".into())]);
        let args = ["a literal; value".to_owned()];
        let McpProcess {
            stdin,
            stdout,
            mut group,
        } = ProcessMcpSpawner
            .spawn(McpProcessLaunch {
                program: as_str(&program),
                cwd: as_str(&scratch.0),
                args: &args,
                env: &env,
            })
            .unwrap();
        fs::File::from(stdin).write_all(b"via pipe\n").unwrap();
        let mut stdout = BufReader::new(Receiver::from_owned_fd(stdout).unwrap());
        let mut lines = Vec::new();
        tokio::time::timeout(Duration::from_secs(3), async {
            for _ in 0..6 {
                let mut line = String::new();
                assert_ne!(stdout.read_line(&mut line).await.unwrap(), 0);
                lines.push(line.trim_end().to_owned());
            }
            while !group.has_exited() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(lines[0], format!("cwd={}", scratch.0.display()));
        assert_eq!(
            &lines[1..4],
            [
                "arg=a literal; value",
                "env=checked value",
                "input=via pipe"
            ]
        );
        let pid: libc::pid_t = lines[4].strip_prefix("pid=").unwrap().parse().unwrap();
        let descendant: libc::pid_t = lines[5]
            .strip_prefix("descendant=")
            .unwrap()
            .parse()
            .unwrap();
        // SAFETY: Read-only group query for the known fixture descendant.
        assert_eq!(unsafe { libc::getpgid(descendant) }, pid);
        group.kill_and_reap();
        let mut remaining = Vec::new();
        tokio::time::timeout(Duration::from_secs(3), stdout.read_to_end(&mut remaining))
            .await
            .unwrap()
            .unwrap();
        assert!(
            remaining.is_empty(),
            "descendant held the pipe or stderr was not discarded"
        );
        // SAFETY: Query this test's recorded child; do not wait for or target another child.
        assert_eq!(
            unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) },
            -1
        );
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ECHILD)
        );
    }
}

#[cfg(all(test, not(target_os = "macos")))]
#[test]
fn stdio_executable_shim_is_explicitly_unsupported() {
    let result = ProcessMcpSpawner.spawn(McpProcessLaunch {
        program: "/unused",
        cwd: "/",
        args: &[],
        env: &std::collections::BTreeMap::new(),
    });
    assert_eq!(result.err(), Some(McpSpawnFailure::Unsupported));
}
