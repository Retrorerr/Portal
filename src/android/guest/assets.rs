//! Portal's own files inside a Linux system.

use super::payload::{self, GuestPayload};
use crate::core::guest_file;
use std::{
    cell::RefCell,
    fmt, io,
    ops::Deref,
    path::{Path, PathBuf},
};

/// `systemctl` for guests, which have no systemd: user services in every
/// session and, through sudo, system services. `systemd-run` keeps its timers
/// with it.
const PORTAL_SYSTEMCTL: &str = include_str!("../../../assets/portal-systemctl.py");

const PYTHON_MODULES: &str = "usr/local/lib/portal/python";

pub(super) fn normalize_guest_text(contents: &str) -> String {
    // The Android build often runs from a Windows checkout. Keep generated
    // guest text deterministic even when Git has materialized an asset with
    // CRLF line endings.
    contents.replace("\r\n", "\n").replace('\r', "\n")
}

/// Installs Portal's files in one Linux system, each only when it changed.
///
/// A file that can't be written is noted and the rest go on: whether the
/// system can start without it is for the caller of [`Self::finish`] to say.
/// Paths are relative to the system, which this stands for as a [`Path`].
pub(crate) struct GuestAssets<'a> {
    root: &'a Path,
    failures: RefCell<Vec<(PathBuf, io::Error)>>,
}

impl Deref for GuestAssets<'_> {
    type Target = Path;

    fn deref(&self) -> &Path {
        self.root
    }
}

impl<'a> GuestAssets<'a> {
    pub(crate) fn new(root: &'a Path) -> Self {
        Self {
            root,
            failures: RefCell::default(),
        }
    }

    /// Install what `sync` does and report what it could not write.
    pub(crate) fn install(root: &'a Path, sync: impl FnOnce(&Self)) -> Result<(), AssetFailures> {
        let assets = Self::new(root);
        sync(&assets);
        assets.finish()
    }

    pub(crate) fn finish(self) -> Result<(), AssetFailures> {
        let failures = self.failures.into_inner();
        if failures.is_empty() {
            Ok(())
        } else {
            Err(AssetFailures(failures))
        }
    }

    pub(super) fn note(&self, path: &Path, result: io::Result<()>) {
        if let Err(error) = result {
            self.failures.borrow_mut().push((path.to_owned(), error));
        }
    }

    pub(super) fn file(&self, path: impl AsRef<Path>, contents: &[u8], mode: u32) {
        let path = self.join(path);
        let written = guest_file::replace_if_changed(&path, contents, mode);
        self.note(&path, written.map(|_| ()));
    }

    pub(super) fn text(&self, path: impl AsRef<Path>, contents: &str) {
        self.file(path, normalize_guest_text(contents).as_bytes(), 0o644);
    }

    pub(super) fn script(&self, path: impl AsRef<Path>, contents: &str) {
        self.file(path, normalize_guest_text(contents).as_bytes(), 0o755);
    }

    pub(super) fn binary(&self, path: impl AsRef<Path>, contents: &[u8]) {
        self.file(path, contents, 0o755);
    }

    /// A Python command: a stub that imports the program, so Python keeps its
    /// bytecode instead of compiling the source at every start. For the
    /// `systemctl` stand-in that is a third of a call's time and 6 MB a
    /// process.
    pub(super) fn python(&self, command: &str, module: &str, source: &str) {
        self.python_module(module, source);
        self.script(
            command,
            &format!(
                "#!/usr/bin/python3 -I\nimport sys\nsys.path.append(\"/{PYTHON_MODULES}\")\n\
                 from {module} import main\nsys.exit(main())\n"
            ),
        );
    }

    /// What a Python command imports when it needs it.
    pub(super) fn python_module(&self, module: &str, source: &str) {
        self.text(format!("{PYTHON_MODULES}/{module}.py"), source);
    }

    pub(super) fn systemctl(&self, command: &str) {
        self.python(command, "portal_systemctl", PORTAL_SYSTEMCTL);
    }

    /// A large file, known to be current by its stamp ([`payload::install`]).
    /// Returns whether it is.
    pub(super) fn payload(
        &self,
        path: impl AsRef<Path>,
        contents: &(impl GuestPayload + ?Sized),
        mode: u32,
    ) -> bool {
        let path = self.join(path);
        let result = payload::install(&path, contents, mode);
        let installed = result.is_ok();
        self.note(&path, result);
        installed
    }

    pub(super) fn link(&self, path: impl AsRef<Path>, target: &str) {
        let path = self.join(path);
        self.note(&path, guest_file::replace_link(&path, Path::new(target)));
    }

    /// A configuration that belongs to the user once it exists.
    pub(super) fn default_text(&self, path: impl AsRef<Path>, contents: &str) {
        if !self.join(&path).exists() {
            self.text(path, contents);
        }
    }
}

/// The files that could not be written, and why.
#[derive(Debug)]
pub(crate) struct AssetFailures(Vec<(PathBuf, io::Error)>);

impl fmt::Display for AssetFailures {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // One cause usually stops them all, and logs are read by people.
        const SHOWN: usize = 4;
        for (index, (path, error)) in self.0.iter().take(SHOWN).enumerate() {
            let separator = if index == 0 { "" } else { "; " };
            write!(f, "{separator}could not write {}: {error}", path.display())?;
        }
        match self.0.len().checked_sub(SHOWN) {
            Some(more @ 1..) => write!(f, "; and {more} more"),
            _ => Ok(()),
        }
    }
}

impl std::error::Error for AssetFailures {}
