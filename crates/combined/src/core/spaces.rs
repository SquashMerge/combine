//! Spaces: terminals grouped by the group a terminal manager put them in, or by the git root,
//! worktree or folder they started in.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use combine_protocol::TermId;

use super::names::{folder_name, group_space_name};
use crate::model::{RootKind, Space, SpaceId, TermGroup, TermInfo};
use crate::ports::{GitEntry, GitProbe};

/// A root a terminal locates to: the space ID and what kind of folder it is.
type Root = (SpaceId, RootKind);

struct Entry {
    terminal: TermId,
    /// The root of the folder it started in, located the first time it was seen and never
    /// again: where a terminal in no group stays.
    first: Root,
    /// Its group, as listed.
    group: Option<TermGroup>,
    /// For a terminal in a group, the foreground folder its root was located from, and that
    /// root. Located again only when the folder changes.
    foreground: Option<(String, Root)>,
    /// The name its group gives the space, made plain.
    space_name: Option<String>,
}

impl Entry {
    fn key(&self) -> Option<&str> {
        self.group.as_ref().map(|group| group.key.as_str())
    }

    /// Its group for a terminal that joins it, with the space's name if this one gives any.
    fn spawn_group(&self) -> Option<TermGroup> {
        let group = self.group.clone()?;
        Some(TermGroup {
            space_name: group.space_name.filter(|_| self.space_name.is_some()),
            tab_name: None,
            ..group
        })
    }

    /// The root this terminal votes for in its group.
    fn group_root(&self) -> &Root {
        self.foreground
            .as_ref()
            .map_or(&self.first, |(_, root)| root)
    }
}

/// Places each listed terminal in a space. A terminal in a group joins the space of every
/// terminal in that group, in the folder most of them are in now; any other terminal stays in
/// the root of the folder it started in.
pub struct Spaces {
    probe: Box<dyn GitProbe>,
    entries: Vec<Entry>,
    /// Each entry's space, in entry order.
    placed: Vec<SpaceId>,
    spaces: Vec<Space>,
    /// Each grouped space's spawn group: the group a terminal started in the space joins.
    groups: BTreeMap<SpaceId, TermGroup>,
}

impl Spaces {
    pub fn new(probe: Box<dyn GitProbe>) -> Spaces {
        Spaces {
            probe,
            entries: Vec::new(),
            placed: Vec::new(),
            spaces: Vec::new(),
            groups: BTreeMap::new(),
        }
    }

    /// Places `list`, the terminals as they are now, in its order. A terminal seen before keeps
    /// the root it started in, a new one is located, and the first of any duplicate IDs wins.
    /// Terminals missing from `list` are dropped.
    pub fn apply_list(&mut self, list: &[TermInfo]) {
        let mut previous = std::mem::take(&mut self.entries);
        for info in list {
            if self.entries.iter().any(|entry| entry.terminal == info.id) {
                continue;
            }
            let entry = match previous.iter().position(|entry| entry.terminal == info.id) {
                Some(index) => previous.swap_remove(index),
                None => Entry {
                    terminal: info.id.clone(),
                    first: self.locate(&info.cwd),
                    group: None,
                    foreground: None,
                    space_name: None,
                },
            };
            let entry = self.update(entry, info);
            self.entries.push(entry);
        }
        self.place();
    }

    pub fn space_of(&self, id: &TermId) -> Option<&SpaceId> {
        self.entries
            .iter()
            .position(|entry| entry.terminal == *id)
            .map(|index| &self.placed[index])
    }

    /// Whether any terminal is placed in `space`.
    pub fn contains(&self, space: &SpaceId) -> bool {
        self.placed.contains(space)
    }

    /// The group a terminal started in `space` joins, so its terminal manager shows it with the
    /// space's others; `None` for a space none of whose terminals is in a group with a usable
    /// key. In a space holding several groups, it is the group of the terminal that names the
    /// space (the first, in list order, whose group names a space), else the first terminal in
    /// a group, in list order. Its `space_name` is what that terminal says, so the new one says
    /// it too and the space keeps its name when it is the last.
    pub fn spawn_group(&self, space: &SpaceId) -> Option<&TermGroup> {
        self.groups.get(space)
    }

    /// The spaces that hold terminals, sorted by ID. Each space's terminals keep list order.
    pub fn spaces(&self) -> &[Space] {
        &self.spaces
    }

    /// Takes in what `info` says now: its group, the name the group gives its space and, in a
    /// group, its foreground folder.
    fn update(&self, mut entry: Entry, info: &TermInfo) -> Entry {
        entry.group = info.group.clone();
        entry.space_name = group_space_name(info);
        entry.foreground = match (&entry.group, info.foreground_cwd.as_deref()) {
            (Some(_), Some(cwd)) => match entry.foreground.take() {
                Some((was, root)) if was == cwd => Some((was, root)),
                _ => Some((cwd.to_string(), self.locate(cwd))),
            },
            _ => None,
        };
        entry
    }

    /// Works out every entry's space, then the spaces.
    fn place(&mut self) {
        // Each group's folder: the root most of its terminals vote for, the first voted for in
        // list order on a tie.
        let mut votes: BTreeMap<&str, Vec<(&Root, usize)>> = BTreeMap::new();
        for entry in &self.entries {
            let Some(group) = entry.key() else {
                continue;
            };
            let tally = votes.entry(group).or_default();
            let root = entry.group_root();
            match tally.iter_mut().find(|(seen, _)| seen.0 == root.0) {
                Some((_, count)) => *count += 1,
                None => tally.push((root, 1)),
            }
        }
        let folders: BTreeMap<&str, &Root> = votes
            .into_iter()
            .map(|(group, tally)| {
                let mut best = tally[0];
                for candidate in &tally[1..] {
                    if candidate.1 > best.1 {
                        best = *candidate;
                    }
                }
                (group, best.0)
            })
            .collect();

        let mut placed = Vec::with_capacity(self.entries.len());
        // Each space, the name its first naming terminal gives it, and its spawn group.
        let mut grouped: BTreeMap<&SpaceId, (Space, Option<&str>, Option<&Entry>)> =
            BTreeMap::new();
        for entry in &self.entries {
            let (id, kind) = match entry.key() {
                Some(group) => folders[group],
                None => &entry.first,
            };
            placed.push(id.clone());
            let (space, name, group) = grouped.entry(id).or_insert_with(|| {
                let space = Space {
                    id: id.clone(),
                    kind: *kind,
                    terminals: Vec::new(),
                    name: String::new(),
                };
                (space, None, None)
            });
            space.terminals.push(entry.terminal.clone());
            let usable = entry
                .key()
                .filter(|key| TermGroup::usable_key(key))
                .map(|_| entry);
            if name.is_none() && entry.space_name.is_some() {
                *name = entry.space_name.as_deref();
                if usable.is_some() {
                    *group = usable;
                }
            } else if group.is_none() {
                *group = usable;
            }
        }
        let groups = grouped
            .values()
            .filter_map(|(space, _, entry)| Some((space.id.clone(), (*entry)?.spawn_group()?)))
            .collect();
        let spaces = grouped
            .into_values()
            .map(|(mut space, name, _)| {
                space.name = name.map_or_else(|| folder_name(&space.id.0), str::to_string);
                space
            })
            .collect();
        self.spaces = spaces;
        self.placed = placed;
        self.groups = groups;
    }

    /// Walks the directory's lexical ancestors, nearest first, for a `.git` entry.
    fn locate(&self, cwd: &str) -> Root {
        let path: PathBuf = Path::new(cwd).components().collect();
        if !path.is_absolute() {
            return (SpaceId(cwd.to_string()), RootKind::Folder);
        }
        for dir in path.ancestors() {
            let Some(name) = dir.to_str() else { continue };
            match self.probe.git_entry(name) {
                GitEntry::Directory => return (SpaceId(name.to_string()), RootKind::Repository),
                GitEntry::File => return (SpaceId(name.to_string()), RootKind::Worktree),
                GitEntry::Absent => {}
            }
        }
        (
            SpaceId(path.to_string_lossy().into_owned()),
            RootKind::Folder,
        )
    }
}
