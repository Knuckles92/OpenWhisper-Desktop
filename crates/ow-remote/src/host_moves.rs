//! Reversible migration of individual records, including across volumes.
//! Only directories chosen by the host's record index are eligible.
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::RemoteError;
use crate::host_folders::{checked_directory, comparable, ensure_owned, invalid, overlaps};
use crate::records::{plain_path, regular_file};

#[derive(Default)]
pub(crate) struct Moves {
    completed: Vec<Transfer>,
    markers: Vec<PathBuf>,
}

struct Transfer {
    source: PathBuf,
    target: PathBuf,
    copied: bool,
}

fn copy_tree(source: &Path, target: &Path) -> Result<(), RemoteError> {
    fs::create_dir(target)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let path = entry.path();
        let dest = target.join(entry.file_name());
        if plain_path(&path, true) {
            copy_tree(&path, &dest)?;
        } else if regular_file(&path) {
            let size = path.metadata()?.len();
            if fs::copy(&path, &dest)? != size {
                return Err(invalid("A record changed during the move."));
            }
        } else {
            return Err(invalid("A record contains a link or an unsupported file."));
        }
    }
    Ok(())
}

impl Moves {
    pub(crate) fn prepare(
        &mut self,
        folder: &Path,
        owner: &str,
        name: &str,
    ) -> Result<(), RemoteError> {
        checked_directory(folder)?;
        let marker = folder.join("owner.json");
        let existed = marker.try_exists()?;
        ensure_owned(folder, owner, name)?;
        if !existed {
            self.markers.push(marker);
        }
        Ok(())
    }

    pub(crate) fn transfer(&mut self, source: PathBuf, target: PathBuf) -> Result<(), RemoteError> {
        if comparable(&source) == comparable(&target) {
            return Ok(());
        }
        if overlaps(&source, &target) || target.try_exists()? || !plain_path(&source, true) {
            return Err(invalid(
                "A destination record already exists or overlaps the original. Choose another folder.",
            ));
        }
        let copied = match fs::rename(&source, &target) {
            Ok(()) => false,
            Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
                let parent = target
                    .parent()
                    .ok_or_else(|| invalid("Invalid record destination."))?;
                let temp = tempfile::Builder::new()
                    .prefix(".move-")
                    .tempdir_in(parent)?;
                let fresh = temp.path().join("copy");
                copy_tree(&source, &fresh)?;
                fs::rename(fresh, &target)?;
                true
            }
            Err(e) => return Err(e.into()),
        };
        self.completed.push(Transfer {
            source,
            target,
            copied,
        });
        Ok(())
    }

    /// Copied sources are removed only once the new settings are durable.
    pub(crate) fn commit(mut self) -> usize {
        let count = self.completed.len();
        self.markers.clear();
        for item in self.completed.drain(..) {
            if item.copied
                && let Err(err) = fs::remove_dir_all(&item.source)
            {
                tracing::warn!(%err,"Kept an original record after a cross-volume move");
            }
        }
        count
    }
}

impl Drop for Moves {
    fn drop(&mut self) {
        for item in self.completed.drain(..).rev() {
            let undone = if item.copied {
                fs::remove_dir_all(&item.target)
            } else {
                fs::rename(&item.target, &item.source)
            };
            if let Err(err) = undone {
                tracing::error!(%err, "Could not return a record to its original location");
            }
        }
        for marker in &self.markers {
            if let Some(parent) = marker.parent()
                && fs::read_dir(parent)
                    .is_ok_and(|mut e| e.all(|v| v.is_ok_and(|f| f.path() == *marker)))
            {
                let _ = fs::remove_file(marker);
            }
        }
    }
}
