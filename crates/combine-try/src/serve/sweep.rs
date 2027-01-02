//! Takes away what ended tests left.

use std::fmt;
use std::io;
use std::path::Path;
use std::process::ExitCode;

use crate::folder::{Folder, Found, Taken};
use crate::run::{note, Runner};
use crate::xcode::{self, Caller, NoXcode};

/// What is left is only what somebody looks after, or a call that is still under way.
const HELD: u8 = 3;

/// 0 when nothing at all is left, 3 when the rest is looked after, 1 when something couldn't be taken
/// away. One that can't be never stops the others.
pub fn run(all: &Path) -> ExitCode {
    let found = match Folder::all(all) {
        Ok(found) => found,
        Err(error) => {
            note(format_args!("{}: {error}", all.display()));
            return ExitCode::FAILURE;
        }
    };
    let (mut is_held, mut is_stuck) = (false, false);
    let mut stuck = |what: fmt::Arguments<'_>| {
        note(what);
        is_stuck = true;
    };
    for found in found {
        match found {
            Found::Unread(error) => stuck(format_args!("{}: {error}", all.display())),
            Found::New(path) => match Folder::remove_new(&path) {
                Ok(is_gone) => is_held |= !is_gone,
                Err(error) => stuck(format_args!("{}: {error}", path.display())),
            },
            Found::Test(path) => match Folder::take_over(&path, &mut is_called) {
                Ok(Taken::Gone) => {}
                Ok(Taken::Held) => is_held = true,
                Ok(Taken::Ours(folder)) => {
                    if let Err(why) = take_away(folder, None) {
                        stuck(format_args!("{}: {why}", path.display()));
                    }
                }
                Err(error) => stuck(format_args!("{}: {error}", path.display())),
            },
        }
    }
    if is_stuck {
        ExitCode::FAILURE
    } else if is_held {
        ExitCode::from(HELD)
    } else {
        ExitCode::SUCCESS
    }
}

/// Whether one of Apple's programs is under way in this test's device set.
fn is_called(folder: &Folder) -> io::Result<bool> {
    let words = folder.logs();
    let mut caller = Caller {
        runner: &mut Runner::new(folder.lock()?),
        words: &words,
        break_off: &mut || false,
    };
    xcode::is_called(&mut caller, &folder.phones()).map_err(io::Error::other)
}

/// Deletes a test's phone and then its folder. Where that fails the folder stays, with the reason.
/// `phone` is the ID of the one that runs, for a helper that knows it.
pub fn take_away(mut folder: Folder, phone: Option<&str>) -> Result<(), String> {
    delete_phone(&mut folder, phone)
        .map_err(|why| format!("a phone stays: {why}"))
        .and_then(|()| {
            let removed = folder.remove();
            removed.map_err(|error| format!("its folder can't be removed: {error}"))
        })
        .inspect_err(|why| folder.keep(why))
}

fn delete_phone(folder: &mut Folder, phone: Option<&str>) -> Result<(), String> {
    folder.mend(phone).map_err(|error| error.to_string())?;
    let made = folder.read_made().map_err(|error| error.to_string())?;
    let is_empty = folder.has_empty_set().map_err(|error| error.to_string())?;
    let mut runner = Runner::new(folder.lock().map_err(|error| error.to_string())?);
    let (words, set) = (folder.logs(), folder.phones());
    let mut caller = Caller {
        runner: &mut runner,
        words: &words,
        break_off: &mut || false,
    };
    // Without `made`, `create` was never called, or somebody deleted it. The set and the processes
    // know, and where there is neither, no Xcode is needed to say so.
    if made.is_none() && is_empty && !xcode::runs(&mut caller, &set, &[])? {
        return Ok(());
    }
    let developer = xcode::developer(&mut caller).map_err(|why| match why {
        NoXcode::Lacks(_) => "there is no Xcode to delete it with".to_owned(),
        NoXcode::Unanswered(why) => format!("xcode-select {}", xcode::tell(&why)),
    })?;
    let made = phone.or(made.as_deref()).unwrap_or_default();
    xcode::clean_up(&mut caller, &developer, &set, made)
}
