//! Which Xcode there is, what it can make, and what is asked of its `simctl`: always for one phone by
//! its full ID, in the device set of this test, never for `booted` or `all`.

mod phone;

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;

use crate::run::{tools, Call, Program, Runner, Unanswered};

pub use phone::{clean_up, is_called, runs, tell, Phone};

const USUAL: &str = "/Applications/Xcode.app/Contents/Developer";
const ASKING: Duration = Duration::from_secs(60);

/// What the host lacks.
#[derive(Debug)]
pub enum Lacks {
    Mac,
    Xcode,
    FirstStart,
    System,
}

/// Why there is no Xcode to work with.
#[derive(Debug)]
pub enum NoXcode {
    Lacks(Lacks),
    Unanswered(Unanswered),
}

impl From<Unanswered> for NoXcode {
    fn from(why: Unanswered) -> Self {
        NoXcode::Unanswered(why)
    }
}

pub struct Xcode {
    pub developer: PathBuf,
    pub version: String,
    pub systems: Vec<System>,
}

/// One iOS, the newest last.
pub struct System {
    id: String,
    pub name: String,
    pub version: String,
    models: Vec<Model>,
}

impl System {
    pub fn models(&self) -> Vec<String> {
        self.models.iter().map(|model| model.name.clone()).collect()
    }
}

#[derive(Clone)]
struct Model {
    id: String,
    name: String,
    scale: u32,
}

/// A phone that can be made.
#[derive(Clone)]
pub struct Choice {
    model_id: String,
    system_id: String,
    pub model: String,
    pub system: String,
    pub scale: u32,
}

/// A way to call one test's programs.
pub struct Caller<'a> {
    pub runner: &'a mut Runner,
    pub words: &'a Path,
    pub break_off: &'a mut dyn FnMut() -> bool,
}

impl Caller<'_> {
    pub(crate) fn call(
        &mut self,
        program: Program,
        developer: Option<&Path>,
        args: impl IntoIterator<Item = impl Into<OsString>>,
        limit: Duration,
    ) -> Result<String, Unanswered> {
        self.keep(program, developer, args, limit, None)
    }

    fn keep(
        &mut self,
        program: Program,
        developer: Option<&Path>,
        args: impl IntoIterator<Item = impl Into<OsString>>,
        limit: Duration,
        kept: Option<&Path>,
    ) -> Result<String, Unanswered> {
        let args = args.into_iter().map(Into::into).collect();
        let call = Call {
            program,
            args,
            developer,
            limit,
            words: self.words,
            kept,
        };
        self.runner.call(&call, self.break_off)
    }
}

/// The chosen Xcode if it has `simctl`, else the usual one.
pub fn developer(caller: &mut Caller<'_>) -> Result<PathBuf, NoXcode> {
    if !cfg!(target_os = "macos") && tools().is_none() {
        return Err(NoXcode::Lacks(Lacks::Mac));
    }
    let mut places = Vec::new();
    match caller.call(Program::XcodeSelect, None, ["-p"], ASKING) {
        Ok(chosen) => places.push(PathBuf::from(chosen.trim())),
        Err(Unanswered::Failed { .. }) => {}
        Err(why) => return Err(why.into()),
    }
    places.push(PathBuf::from(USUAL));
    places
        .into_iter()
        .find(|place| place.is_absolute() && place.join("usr/bin/simctl").is_file())
        .ok_or(NoXcode::Lacks(Lacks::Xcode))
}

impl Xcode {
    pub fn find(caller: &mut Caller<'_>) -> Result<Xcode, NoXcode> {
        let developer = developer(caller)?;
        let at = Some(developer.as_path());
        match caller.call(Program::Xcodebuild, at, ["-checkFirstLaunchStatus"], ASKING) {
            Ok(_) => {}
            Err(Unanswered::Failed { .. }) => return Err(NoXcode::Lacks(Lacks::FirstStart)),
            Err(why) => return Err(why.into()),
        }
        let said = caller.call(Program::Xcodebuild, at, ["-version"], ASKING)?;
        let version = said
            .lines()
            .next()
            .unwrap_or_default()
            .trim_start_matches("Xcode ")
            .to_owned();
        let said = caller.call(
            Program::Xcrun,
            at,
            ["simctl", "list", "-j", "runtimes"],
            ASKING,
        )?;
        let systems = read_systems(&said)?;
        if systems.iter().all(|system| system.models.is_empty()) {
            return Err(NoXcode::Lacks(Lacks::System));
        }
        Ok(Xcode {
            developer,
            version,
            systems,
        })
    }

    /// The newest system that has this model. Without one: the newest plain iPhone of the newest system.
    pub fn choose(&self, model: Option<&str>) -> Option<Choice> {
        self.systems.iter().rev().find_map(|system| {
            let found = match model {
                Some(name) => system.models.iter().find(|model| model.name == name),
                None => plain(&system.models).or_else(|| system.models.last()),
            }?;
            Some(Choice {
                model_id: found.id.clone(),
                system_id: system.id.clone(),
                model: found.name.clone(),
                system: system.name.clone(),
                scale: found.scale,
            })
        })
    }

    pub fn models(&self) -> Vec<String> {
        let mut all: Vec<_> = self.systems.iter().flat_map(System::models).collect();
        all.sort();
        all.dedup();
        all
    }
}

/// `iPhone 17`, not `iPhone 17 Pro` or `iPhone 17e`.
fn plain(models: &[Model]) -> Option<&Model> {
    let number = |model: &Model| model.name.strip_prefix("iPhone ")?.parse::<u32>().ok();
    models
        .iter()
        .filter(|model| number(model).is_some())
        .max_by_key(|model| number(model))
}

#[derive(Deserialize)]
struct Runtimes {
    runtimes: Vec<Runtime>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Runtime {
    identifier: String,
    name: String,
    version: String,
    #[serde(default)]
    platform: String,
    #[serde(default)]
    is_available: bool,
    #[serde(default)]
    supported_device_types: Vec<DeviceType>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeviceType {
    identifier: String,
    name: String,
    bundle_path: PathBuf,
    #[serde(default)]
    product_family: String,
}

fn read_systems(said: &str) -> Result<Vec<System>, Unanswered> {
    let found: Runtimes = read_json(said)?;
    let mut systems: Vec<_> = found
        .runtimes
        .into_iter()
        .filter(|it| it.is_available && it.platform == "iOS")
        .map(|it| System {
            id: it.identifier,
            name: it.name,
            version: it.version,
            models: it
                .supported_device_types
                .into_iter()
                .filter(|kind| kind.product_family == "iPhone")
                .map(|kind| Model {
                    scale: scale(&kind.bundle_path),
                    id: kind.identifier,
                    name: kind.name,
                })
                .collect(),
        })
        .collect();
    systems.sort_by_key(|system| numbers(&system.version));
    Ok(systems)
}

fn numbers(version: &str) -> Vec<u32> {
    version
        .split('.')
        .map(|part| part.parse().unwrap_or(0))
        .collect()
}

fn read_json<T: for<'a> Deserialize<'a>>(said: &str) -> Result<T, Unanswered> {
    serde_json::from_str(said).map_err(|why| Unanswered::Failed {
        code: None,
        words: format!("simctl gave a list that can't be read: {why}"),
    })
}

/// Pixels for each point on the model's screen.
fn scale(bundle: &Path) -> u32 {
    let read = || -> Option<u32> {
        let bytes = fs::read(bundle.join("Contents/Resources/capabilities.plist")).ok()?;
        let whole: plist::Value = plist::from_bytes(&bytes).ok()?;
        let whole = whole.as_dictionary()?;
        let facts = whole
            .get("capabilities")
            .and_then(plist::Value::as_dictionary)
            .unwrap_or(whole);
        let screen = facts.get("ScreenDimensionsCapability")?.as_dictionary()?;
        let scale = screen.get("main-screen-scale")?;
        let scale = scale
            .as_real()
            .or_else(|| scale.as_unsigned_integer().map(|it| it as f64))?;
        (1.0..=4.0).contains(&scale).then_some(scale as u32)
    };
    read().unwrap_or(3)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_plain_iphone_is_chosen() {
        let kind = |name: &str| serde_json::json!({"identifier": format!("id.{name}"), "name": name, "bundlePath": "/none", "productFamily": if name.starts_with("iPad") { "iPad" } else { "iPhone" }});
        let runtime = |version: &str, available: bool, kinds: &[&str]| {
            serde_json::json!({"identifier": format!("ios.{version}"), "name": format!("iOS {version}"), "version": version, "platform": "iOS", "isAvailable": available,
                "supportedDeviceTypes": kinds.iter().map(|name| kind(name)).collect::<Vec<_>>()})
        };
        let said = serde_json::json!({"runtimes": [
            runtime("27.10", true, &["iPhone 9", "iPhone 17", "iPhone 18 Pro", "iPhone 17e", "iPad Air"]),
            runtime("27.9", true, &["iPhone 16", "iPhone 12"]),
            runtime("28.0", false, &["iPhone 20"]),
        ]});
        let xcode = Xcode {
            developer: PathBuf::new(),
            version: String::new(),
            systems: read_systems(&said.to_string()).unwrap(),
        };
        let choice = xcode.choose(None).unwrap();
        assert_eq!(
            (choice.model.as_str(), choice.system.as_str()),
            ("iPhone 17", "iOS 27.10")
        );
        assert_eq!(xcode.choose(Some("iPhone 12")).unwrap().system, "iOS 27.9");
        assert!(xcode.choose(Some("iPad Air")).is_none());
        assert!(xcode.choose(Some("iPhone 20")).is_none());
    }
}
