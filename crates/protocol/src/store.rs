//! Remembers this computer's identity and the ones it paired with.

use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::secure::{Identity, PublicKey};

const IDENTITY: &str = "identity";
const TRUSTED: &str = "trusted";

pub struct Store {
    folder: PathBuf,
    pub identity: Arc<Identity>,
    trusted: Vec<PublicKey>,
}

impl Store {
    /// Creates the folder and a new identity the first time. A damaged file is an
    /// error, because replacing it would silently undo every pairing.
    pub fn open(folder: &Path) -> io::Result<Self> {
        let mut builder = DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(folder)?;

        let identity = match read(&folder.join(IDENTITY))? {
            Some(bytes) => {
                Identity::from_bytes(&bytes).ok_or_else(|| damaged(&folder.join(IDENTITY)))?
            }
            None => {
                let identity = Identity::generate()?;
                write(folder, IDENTITY, &identity.to_bytes())?;
                identity
            }
        };
        let (trusted, rest) = match read(&folder.join(TRUSTED))? {
            Some(bytes) => {
                let (keys, rest) = bytes.as_chunks();
                (keys.to_vec(), rest.len())
            }
            None => (Vec::new(), 0),
        };
        if rest != 0 {
            return Err(damaged(&folder.join(TRUSTED)));
        }
        Ok(Self {
            folder: folder.to_path_buf(),
            identity: Arc::new(identity),
            trusted,
        })
    }

    pub fn trusted(&self) -> &[PublicKey] {
        &self.trusted
    }

    pub fn trust(&mut self, key: PublicKey) -> io::Result<()> {
        if self.trusted.contains(&key) {
            return Ok(());
        }
        let trusted = [self.trusted.as_slice(), &[key]].concat();
        write(&self.folder, TRUSTED, trusted.as_flattened())?;
        self.trusted = trusted;
        Ok(())
    }
}

fn read(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Replaces the file in one step, so an interruption cannot leave half of it.
fn write(folder: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let temporary = folder.join(format!("{name}.new"));
    let mut options = OpenOptions::new();
    // Only a new file gets the permissions below.
    match fs::remove_file(&temporary) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    options.write(true).create_new(true);
    // On Windows, the user's profile folder is already private.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&temporary)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(temporary, folder.join(name))
}

fn damaged(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("{} is damaged", path.display()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let name = format!("extendisplay-{name}-{}", std::process::id());
            Self(std::env::temp_dir().join(name))
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn remembers_the_identity_and_the_paired_computers() {
        let folder = Folder::new("remembers");
        let mut store = Store::open(&folder.0).unwrap();
        let public = *store.identity.public();
        store.trust([1; 32]).unwrap();
        store.trust([2; 32]).unwrap();
        store.trust([1; 32]).unwrap();

        let store = Store::open(&folder.0).unwrap();
        assert_eq!(*store.identity.public(), public);
        assert_eq!(store.trusted(), [[1; 32], [2; 32]]);
    }

    #[cfg(unix)]
    #[test]
    fn only_the_user_can_read_the_files() {
        use std::os::unix::fs::PermissionsExt;
        let folder = Folder::new("private");
        Store::open(&folder.0).unwrap();
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&folder.0), 0o700);
        assert_eq!(mode(&folder.0.join(IDENTITY)), 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn a_leftover_temporary_file_does_not_loosen_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let folder = Folder::new("leftover");
        let mut store = Store::open(&folder.0).unwrap();
        let temporary = folder.0.join("trusted.new");
        fs::write(&temporary, b"x").unwrap();
        fs::set_permissions(&temporary, fs::Permissions::from_mode(0o644)).unwrap();
        store.trust([1; 32]).unwrap();
        let mode = fs::metadata(folder.0.join(TRUSTED)).unwrap().permissions();
        assert_eq!(mode.mode() & 0o777, 0o600);
    }

    #[test]
    fn a_damaged_file_is_not_replaced() {
        let folder = Folder::new("damaged");
        Store::open(&folder.0).unwrap();
        for name in [TRUSTED, IDENTITY] {
            fs::write(folder.0.join(name), [0; 5]).unwrap();
            assert!(Store::open(&folder.0).is_err());
            assert_eq!(fs::read(folder.0.join(name)).unwrap(), [0; 5]);
            fs::remove_file(folder.0.join(name)).unwrap();
        }
    }
}
