#![allow(dead_code)]
//! Scratch repositories with their own `HOME` and git settings, and the git adapter over them.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use combined::adapters::git::{default_programs, GitConfig, GitLocalChanges};
use combined::testing::{write_executable, ShortTempDir};

/// A scratch folder with a repository, the home its git runs in and the daemon's data folder.
pub struct Scratch {
    temp: ShortTempDir,
    git: PathBuf,
    pub repo: PathBuf,
}

impl Scratch {
    /// A repository on `main` with no commit.
    pub fn empty() -> Scratch {
        let temp = ShortTempDir::new();
        let git = default_programs()
            .into_iter()
            .find(|path| path.is_file())
            .expect("these tests need git");
        for folder in ["home", "data", "repo"] {
            fs::create_dir(temp.path().join(folder)).unwrap();
        }
        let repo = temp.path().join("repo");
        let scratch = Scratch { temp, git, repo };
        scratch.git(&["init", "-q", "-b", "main"]);
        scratch
    }

    /// A repository with one commit of `f` and `g`.
    pub fn new() -> Scratch {
        let scratch = Scratch::empty();
        scratch.write("f", "one\ntwo\nthree\n");
        scratch.write("g", "four\nfive\nsix\n");
        scratch.commit("first");
        scratch
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.temp.path().join(name)
    }

    pub fn plain_git(&self, folder: &Path, args: &[&str]) -> Command {
        let mut command = Command::new(&self.git);
        command
            .current_dir(folder)
            // A commit starts it in the background, where it writes a lock file for a moment.
            .args(["-c", "maintenance.auto=false"])
            .args(args)
            .env_clear()
            .env("HOME", self.path("home"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.invalid");
        command
    }

    pub fn git_in(&self, folder: &Path, args: &[&str]) -> String {
        let output = self.plain_git(folder, args).output().unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    pub fn git(&self, args: &[&str]) -> String {
        self.git_in(&self.repo, args)
    }

    pub fn write(&self, name: impl AsRef<Path>, content: impl AsRef<[u8]>) {
        let path = self.repo.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    pub fn append(&self, name: &str, content: &[u8]) {
        let path = self.path(name);
        let mut text = fs::read(&path).unwrap_or_default();
        text.extend_from_slice(content);
        fs::write(path, text).unwrap();
    }

    pub fn commit(&self, message: &str) -> String {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
        self.git(&["rev-parse", "HEAD"])
    }

    pub fn config(&self) -> GitConfig {
        let mut config = GitConfig::new(self.path("data"), Some(self.path("home").into()));
        config.environment = vec![("GIT_CONFIG_NOSYSTEM".into(), "1".into())];
        config
    }

    pub fn adapter(&self) -> GitLocalChanges {
        GitLocalChanges::new(self.config()).unwrap()
    }

    /// The adapter with a script for git, which runs the real one as `$git`.
    pub fn with_script(
        &self,
        script: &str,
        change: impl FnOnce(&mut GitConfig),
    ) -> GitLocalChanges {
        let path = self.path("git-script");
        let real = self.git.display();
        write_executable(&path, &format!("#!/bin/sh\ngit='{real}'\n{script}\n"));
        let mut config = self.config();
        config.programs = vec![path];
        change(&mut config);
        GitLocalChanges::new(config).unwrap()
    }

    /// How many private indexes are left.
    pub fn private_folders(&self) -> usize {
        fs::read_dir(self.path("data/changes")).unwrap().count()
    }
}

/// Whether the process `pid` names is still there.
pub fn alive(pid: &str) -> bool {
    Command::new("/bin/kill")
        .args(["-0", pid.trim()])
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap()
        .success()
}
