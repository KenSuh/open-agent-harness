use crate::wiki::{self, FinishWikiInventory, FinishWikiRoots, WalkEntry};

use super::{
    BTreeMap, Duration, Instant, MAX_PATHS, Path, PathBuf, Paths, Stamp, check_revision, io,
    stamp_at, too_many_paths,
};
use crate::lease_document::FinishCommandError;

const MAX_NAME_ENTRIES: usize = 131_072;
const MAX_NAME_BYTES: usize = 32 * 1024 * 1024;

pub(super) struct WikiEvidence {
    roots: FinishWikiRoots,
    state: PathBuf,
    pub(super) inventory: FinishWikiInventory,
    locations: BTreeMap<PathBuf, Location>,
}

impl WikiEvidence {
    pub(super) fn collect(
        roots: FinishWikiRoots,
        state: PathBuf,
        paths: &mut Paths,
    ) -> io::Result<Self> {
        let (inventory, locations) = inventory(&roots, &state, Some(paths))?;
        Ok(Self {
            roots,
            state,
            inventory,
            locations,
        })
    }

    pub(super) fn ready(&mut self, task: &str) -> Result<(), FinishCommandError> {
        let (inventory, locations) = inventory(&self.roots, &self.state, None)
            .map_err(|error| super::unverified_evidence(task, &error))?;
        if inventory != self.inventory || !authorities(&locations).eq(authorities(&self.locations))
        {
            return Err(super::changed_during_finish(
                task,
                "Wiki inventory or location",
            ));
        }
        self.locations = locations;
        Ok(())
    }

    pub(super) fn fits_with(&self, paths: &Paths) -> bool {
        paths.0.len()
            + self
                .locations
                .keys()
                .filter(|path| !paths.0.contains_key(*path))
                .count()
            <= MAX_PATHS
    }

    pub(super) fn check(
        &self,
        task: &str,
        deadline: Option<(Instant, Duration)>,
    ) -> Result<(), FinishCommandError> {
        for (path, location) in &self.locations {
            let identity_only = !location.listing;
            check_revision(path, location.entry, false, identity_only, task, deadline)?;
            if location.entry.is_some_and(|entry| entry.redirected) {
                check_revision(path, location.target, true, identity_only, task, deadline)?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Location {
    entry: Option<Stamp>,
    target: Option<Stamp>,
    listing: bool,
    authority: bool,
}

impl Location {
    fn read(path: &Path, listing: bool, authority: bool) -> io::Result<Self> {
        let entry = stamp_at(path, false)?;
        let target = if entry.is_some_and(|entry| entry.redirected) {
            stamp_at(path, true)?
        } else {
            None
        };
        let mut location = Self {
            entry,
            target,
            listing: false,
            authority,
        };
        location.listing = listing && location.effective().is_some_and(|stamp| stamp.directory);
        Ok(location)
    }

    fn identity_only(self) -> Self {
        Self {
            entry: self.entry.map(Stamp::identity_only),
            target: self.target.map(Stamp::identity_only),
            ..self
        }
    }

    fn effective(&self) -> Option<Stamp> {
        if self.entry.is_some_and(|stamp| stamp.redirected) {
            self.target
        } else {
            self.entry
        }
    }
}

fn authorities(locations: &BTreeMap<PathBuf, Location>) -> impl Iterator<Item = (&Path, Location)> {
    locations
        .iter()
        .filter(|(_, location)| location.authority)
        .map(|(path, location)| (path.as_path(), location.identity_only()))
}

fn observe_location(
    locations: &mut BTreeMap<PathBuf, Location>,
    path: &Path,
    current: Location,
) -> io::Result<()> {
    if locations.len() >= MAX_PATHS && !locations.contains_key(path) {
        return Err(too_many_paths());
    }
    let initial = locations.entry(path.to_owned()).or_insert(current);
    initial.listing |= current.listing;
    initial.authority |= current.authority;
    if current.authority
        && (initial.entry.map(Stamp::identity_only) != current.entry.map(Stamp::identity_only)
            || initial.target.map(Stamp::identity_only) != current.target.map(Stamp::identity_only))
    {
        return Err(io::Error::other(
            "Wiki location changed during its inventory",
        ));
    }
    Ok(())
}

fn inventory(
    roots: &FinishWikiRoots,
    state: &Path,
    mut paths: Option<&mut Paths>,
) -> io::Result<(FinishWikiInventory, BTreeMap<PathBuf, Location>)> {
    let mut locations = BTreeMap::new();
    let mut archives = Vec::new();
    let mut entries = 0;
    let mut name_bytes = 0;
    let requested = Location::read(&roots.requested, false, true)?;
    let resolved = Location::read(&roots.dir, true, true)?;
    if requested.effective().map(Stamp::identity_only)
        != resolved.effective().map(Stamp::identity_only)
    {
        return Err(io::Error::other(
            "Wiki directory changed while resolving its location",
        ));
    }
    let active = resolved.listing;
    locations.insert(roots.requested.clone(), requested);
    locations.insert(roots.dir.clone(), resolved);
    locations
        .entry(state.to_owned())
        .or_insert(Location::read(state, false, true)?);
    if let Some(paths) = &mut paths {
        for name in ["index.md", "log.md"] {
            paths.watch_reference(&roots.dir.join(name))?;
        }
    }
    let mut list = |root: &Path, content: bool| {
        let location = Location::read(root, true, true)?;
        observe_location(&mut locations, root, location)?;
        if !location.listing {
            return Ok(Vec::new());
        }
        wiki::walk_files(root, true, |path, kind| {
            entries += 1;
            name_bytes += path.as_os_str().as_encoded_bytes().len();
            if entries > MAX_NAME_ENTRIES || name_bytes > MAX_NAME_BYTES {
                return Err(io::Error::other("Wiki name inventory exceeds its limit"));
            }
            let listing = matches!(kind, WalkEntry::Directory);
            let relative = path.strip_prefix(root).map_err(io::Error::other)?;
            let archive =
                content && !listing && path.parent() == Some(root) && wiki::is_finish_archive(path);
            let page = content && !listing && wiki::reads_page(relative);
            match kind {
                WalkEntry::Directory | WalkEntry::Symlink => {
                    let location = Location::read(path, listing, listing || page || archive)?;
                    if listing
                        && path != root
                        && location.entry.is_some_and(|stamp| stamp.redirected)
                    {
                        return Err(io::Error::other(
                            "cannot witness a redirected Wiki directory",
                        ));
                    }
                    observe_location(&mut locations, path, location)?;
                }
                WalkEntry::File => {}
            }
            if archive {
                archives.push(path.to_owned());
            }
            if let Some(paths) = &mut paths
                && (archive || page && matches!(kind, WalkEntry::File))
            {
                paths.watch_reference(path)?;
            }
            Ok(())
        })
    };
    let (files, links) = if active {
        let files = list(&roots.dir, true)?;
        let links = roots
            .links
            .iter()
            .map(|root| list(root, false).map(|files| (root.clone(), files)))
            .collect::<io::Result<_>>()?;
        (files, links)
    } else {
        (Vec::new(), Vec::new())
    };
    archives.sort_unstable();
    archives.dedup();
    Ok((
        FinishWikiInventory {
            dir: roots.dir.clone(),
            active,
            files,
            archives,
            links,
        },
        locations,
    ))
}
