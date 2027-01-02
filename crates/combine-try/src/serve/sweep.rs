//! Takes away what ended tests left.

use std::path::Path;
use std::process::ExitCode;

use crate::folder::Folder;
use crate::run::Runner;
use crate::xcode::{self, Caller, NoXcode};

/// 0 when nothing is left but tests that somebody looks after.
pub fn run(all: &Path) -> ExitCode {
    let folders = match Folder::all(all) {
        Ok(folders) => folders,
        Err(error) => {
            eprintln!("combine-try: {}: {error}", all.display());
            return ExitCode::FAILURE;
        }
    };
    let mut is_clean = true;
    for path in folders {
        match Folder::take_over(&path) {
            Ok(None) => {}
            Ok(Some(folder)) => is_clean &= take_away(folder, None).is_ok(),
            Err(error) => {
                eprintln!("combine-try: {}: {error}", path.display());
                is_clean = false;
            }
        }
    }
    if is_clean {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// Deletes a test's phone and then its folder. Where that fails all stays, with the reason. `phone` is
/// the ID of the one that runs, for a helper that knows it.
pub fn take_away(mut folder: Folder, phone: Option<&str>) -> Result<(), String> {
    let why = match delete_phone(&mut folder, phone) {
        Ok(()) => {
            let path = folder.phones();
            return folder.remove().map_err(|error| {
                let why = format!("{} can't be removed: {error}", path.display());
                eprintln!("combine-try: {why}");
                why
            });
        }
        Err(why) => why,
    };
    eprintln!("combine-try: a phone stays: {why}");
    folder.keep(&why);
    Err(why)
}

fn delete_phone(folder: &mut Folder, phone: Option<&str>) -> Result<(), String> {
    folder.mend(phone).map_err(|error| error.to_string())?;
    let Some(made) = folder.read_made().map_err(|error| error.to_string())? else {
        // `create` was never called.
        return Ok(());
    };
    let mut runner = Runner::new(folder.lock().map_err(|error| error.to_string())?);
    let (words, set) = (folder.logs(), folder.phones());
    let mut caller = Caller {
        runner: &mut runner,
        words: &words,
        break_off: &mut || false,
    };
    let developer = xcode::developer(&mut caller).map_err(|why| match why {
        NoXcode::Lacks(_) => "there is no Xcode to delete it with".to_owned(),
        NoXcode::Unanswered(why) => format!("xcode-select {}", xcode::tell(&why)),
    })?;
    xcode::clean_up(&mut caller, &developer, &set, phone.unwrap_or(&made))
}
