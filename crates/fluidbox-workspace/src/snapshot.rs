//! Snapshot v1. A stream of length-prefixed metadata records plus raw file
//! bodies and SHA-256 trailers. A zero length ends each tree. The initial
//! tree omits bodies. The outer transfer frames checkpoint *across* files,
//! so a million small files don't mean a million object-store operations.
use rustix::fs::{self, Dir, FileType, Mode, OFlags};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

pub const MAGIC: &[u8; 8] = b"FBXOUT01";
pub const BLOCK: usize = 1024 * 1024;
// A record carries ONE name (never an entire path) and at most one
// symlink target. No file data or directory listings go into this buffer.
pub const HEADER: usize = 128 * 1024;
pub const ROOT: &str = "";

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    File,
    Directory,
    Symlink,
    Socket,
    Fifo,
    Character,
    Block,
    Unknown,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub parent: String,
    pub name_hex: String,
    pub kind: Kind,
    pub mode: u32,
    pub size: u64,
    pub target_hex: Option<String>,
    pub error: Option<i32>,
}

impl Entry {
    pub fn id(&self) -> io::Result<String> {
        let bad = || io::Error::other("invalid workspace record");
        let parent = hex::decode(&self.parent).map_err(|_| bad())?;
        let name = hex::decode(&self.name_hex).map_err(|_| bad())?;
        if !matches!(parent.len(), 0 | 32)
            || name.is_empty()
            || name.contains(&0)
            || name.contains(&b'/')
            || name == b"."
            || name == b".."
            || self.mode > 0o7777
            || self.size > i64::MAX as u64
            || self.size != 0 && !self.body()
            || self.parent != hex::encode(&parent)
            || self.name_hex != hex::encode(&name)
            || (self.kind == Kind::Symlink && self.error.is_none()) != self.target_hex.is_some()
            || self
                .target_hex
                .as_ref()
                .is_some_and(|s| hex::decode(s).map_or(true, |b| b.is_empty() || b.contains(&0)))
            || self.kind == Kind::Unknown && self.error.is_none()
        {
            return Err(bad());
        }
        let mut h = Sha256::new();
        h.update([parent.len() as u8]);
        h.update(parent);
        h.update(name);
        Ok(hex::encode(h.finalize()))
    }
    pub fn body(&self) -> bool {
        self.kind == Kind::File && self.error.is_none()
    }
}

const DIRECTORY: OFlags = OFlags::RDONLY.union(OFlags::DIRECTORY);
fn open(dir: &File, name: &std::ffi::OsStr, flags: OFlags) -> io::Result<File> {
    let flags = flags | OFlags::CLOEXEC | OFlags::NOFOLLOW;
    #[cfg(target_os = "linux")]
    let fd = fs::openat2(
        dir,
        name,
        flags,
        Mode::empty(),
        fs::ResolveFlags::NO_XDEV | fs::ResolveFlags::BENEATH | fs::ResolveFlags::NO_MAGICLINKS,
    )?;
    #[cfg(not(target_os = "linux"))]
    let fd = fs::openat(dir, name, flags, Mode::empty())?;
    Ok(fd.into())
}

// Production workers run on Linux. Probe with O_PATH, including bind mounts
// and specials, before opening anything for data. The only writer (the runner)
// has exited and the mount remains read-only for the entire walk.
fn inspect(dir: &File, name: &std::ffi::OsStr, e: &mut Entry) -> io::Result<Option<File>> {
    #[cfg(target_os = "linux")]
    let st = fs::fstat(open(dir, name, OFlags::PATH)?)?;
    #[cfg(not(target_os = "linux"))]
    let st = fs::statat(dir, name, fs::AtFlags::SYMLINK_NOFOLLOW)?;
    if st.st_dev != fs::fstat(dir)?.st_dev {
        return Err(io::Error::from_raw_os_error(
            rustix::io::Errno::XDEV.raw_os_error(),
        ));
    }
    #[allow(clippy::unnecessary_cast)]
    let mode = (st.st_mode & 0o7777) as u32;
    e.mode = mode;
    e.kind = match FileType::from_raw_mode(st.st_mode) {
        FileType::RegularFile => Kind::File,
        FileType::Directory => Kind::Directory,
        FileType::Symlink => Kind::Symlink,
        FileType::Fifo => Kind::Fifo,
        FileType::Socket => Kind::Socket,
        FileType::CharacterDevice => Kind::Character,
        FileType::BlockDevice => Kind::Block,
        _ => return Err(io::Error::other("unknown type")),
    };
    match e.kind {
        Kind::File => {
            // O_NONBLOCK is valid only on the data open, never the O_PATH probe.
            let f = open(dir, name, OFlags::RDONLY | OFlags::NONBLOCK)?;
            let now = fs::fstat(&f)?;
            if (now.st_dev, now.st_ino, now.st_size) != (st.st_dev, st.st_ino, st.st_size) {
                return Err(io::Error::other("unstable entry"));
            }
            e.size = f.metadata()?.len();
            return Ok(Some(f));
        }
        Kind::Directory => {
            open(dir, name, DIRECTORY)?;
        }
        Kind::Symlink => {
            e.target_hex = Some(hex::encode(
                fs::readlinkat(dir, name, Vec::new())?.as_bytes(),
            ))
        }
        _ => {}
    }
    Ok(None)
}

// A disk queue keeps the number of descriptors constant. Reopen component
// by component so the kernel never has to resolve a PATH_MAX-sized path.
// Scratch is outside the input. Only the current path lives in memory.
fn walk(
    root: &Path,
    scratch: &Path,
    git: bool,
    mut visit: impl FnMut(&Path, &Entry, Option<File>) -> io::Result<()>,
) -> io::Result<()> {
    let root = File::open(root)?;
    let mut queue = tempfile::tempfile_in(scratch)?;
    let mut cursor = 0;
    let mut path = PathBuf::new();
    let mut parent = String::new();
    loop {
        let mut dir = root.try_clone()?;
        for part in path.iter() {
            dir = open(&dir, part, DIRECTORY)?;
        }
        for item in Dir::read_from(&dir)? {
            let item = item?;
            let raw = item.file_name().to_bytes();
            if raw == b"." || raw == b".." || git && raw.eq_ignore_ascii_case(b".git") {
                continue;
            }
            let name = std::ffi::OsStr::from_bytes(raw);
            let mut e = Entry {
                parent: parent.clone(),
                name_hex: hex::encode(raw),
                kind: Kind::Unknown,
                mode: 0,
                size: 0,
                target_hex: None,
                error: None,
            };
            let f = inspect(&dir, name, &mut e).unwrap_or_else(|err| {
                e.error = Some(err.raw_os_error().unwrap_or(-1));
                None
            });
            path.push(name);
            visit(&path, &e, f)?;
            if e.kind == Kind::Directory && e.error.is_none() {
                let bytes = path.as_os_str().as_bytes();
                queue.write_all(&(bytes.len() as u64).to_be_bytes())?;
                queue.write_all(bytes)?;
                queue.write_all(e.id()?.as_bytes())?;
            }
            path.pop();
        }
        let end = queue.stream_position()?;
        if cursor == end {
            return Ok(());
        }
        queue.seek(SeekFrom::Start(cursor))?;
        let mut len = [0; 8];
        queue.read_exact(&mut len)?;
        let mut buf = vec![0; u64::from_be_bytes(len) as usize];
        queue.read_exact(&mut buf)?;
        path = std::ffi::OsStr::from_bytes(&buf).into();
        let mut id = [0; 64];
        queue.read_exact(&mut id)?;
        parent = String::from_utf8(id.to_vec()).map_err(io::Error::other)?;
        cursor = queue.stream_position()?;
        queue.seek(SeekFrom::Start(end))?;
    }
}

/// Git sees only ordinary files and literal links in a fresh private tree.
/// In particular even a nested .git file pointing out of the tree is inert.
pub(crate) fn project(root: &Path, dest: &Path) -> io::Result<()> {
    use std::os::unix::fs::{symlink, PermissionsExt};
    std::fs::create_dir(dest)?;
    walk(root, dest.parent().unwrap(), true, |path, e, f| {
        if e.error.is_some() {
            return Err(io::Error::other("incomplete Git input"));
        }
        let to = dest.join(path);
        if let Some(mut f) = f {
            let mut out = File::create_new(to)?;
            if io::copy(&mut f, &mut out)? != e.size {
                return Err(io::Error::other("short file"));
            }
            if e.mode & 0o111 != 0 {
                out.set_permissions(std::fs::Permissions::from_mode(0o700))?
            }
        } else if e.kind == Kind::Directory {
            std::fs::create_dir(to)?
        } else if let Some(target) = &e.target_hex {
            symlink(
                std::ffi::OsStr::from_bytes(&hex::decode(target).map_err(io::Error::other)?),
                to,
            )?
        }
        Ok(())
    })
}

pub fn tree(root: &Path, scratch: &Path, initial: bool, out: &mut impl Write) -> io::Result<()> {
    let mut buf = vec![0; 64 * 1024];
    walk(root, scratch, false, |_, e, file| {
        if initial && e.error.is_some() {
            return Err(io::Error::other("incomplete starting tree"));
        }
        let header = serde_json::to_vec(e)?;
        if header.len() > HEADER {
            return Err(io::Error::other("entry encoding overflow"));
        }
        out.write_all(&(header.len() as u32).to_be_bytes())?;
        out.write_all(&header)?;
        if let Some(mut f) = file {
            let mut h = Sha256::new();
            let mut remaining = e.size;
            loop {
                let n = f.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                remaining = remaining
                    .checked_sub(n as u64)
                    .ok_or_else(|| io::Error::other("file grew"))?;
                h.update(&buf[..n]);
                if !initial {
                    out.write_all(&buf[..n])?
                }
            }
            if remaining != 0 {
                return Err(io::Error::other("short read"));
            }
            out.write_all(&h.finalize())?;
        }
        Ok(())
    })?;
    out.write_all(&0u32.to_be_bytes())
}

/// On retry re-read the source and send just the hashes of checkpointed
/// frames. The receiver rejects any prefix divergence before accepting a tail.
pub struct Frames<W> {
    out: W,
    skip: u64,
    digest: Sha256,
    buf: Vec<u8>,
}
impl<W: Write> Frames<W> {
    pub fn start(mut out: W, skip: u64) -> io::Result<Self> {
        out.write_all(MAGIC)?;
        Ok(Self {
            out,
            skip,
            digest: Sha256::new(),
            buf: Vec::with_capacity(BLOCK),
        })
    }
    fn emit(&mut self) -> io::Result<()> {
        let hash = Sha256::digest(&self.buf);
        let len = (self.buf.len() as u32).to_be_bytes();
        self.digest.update(len);
        self.digest.update(hash);
        self.out.write_all(&len)?;
        self.out.write_all(&hash)?;
        if self.skip == 0 {
            self.out.write_all(&self.buf)?
        } else {
            self.skip -= 1
        }
        self.buf.clear();
        Ok(())
    }
    pub fn finish(mut self) -> io::Result<()> {
        if !self.buf.is_empty() {
            self.emit()?
        }
        if self.skip > 0 {
            return Err(io::Error::other("source shortened"));
        }
        self.out.write_all(&0u32.to_be_bytes())?;
        self.out.write_all(&self.digest.finalize())?;
        self.out.flush()
    }
}
impl<W: Write> Write for Frames<W> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        let n = b.len().min(BLOCK - self.buf.len());
        self.buf.extend_from_slice(&b[..n]);
        if self.buf.len() == BLOCK {
            self.emit()?
        }
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn arbitrary_bytes_and_inert_entries() {
        use std::os::unix::{fs::symlink, net::UnixListener};
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("repo");
        std::fs::create_dir_all(root.join("nested/.git")).unwrap();
        std::fs::write(root.join("nested/.git/config"), b"opaque").unwrap();
        // APFS rejects ill-formed UTF-8 at create time. Exercise arbitrary
        // name bytes on Linux, including in the production worker image.
        let raw: &[u8] = if cfg!(target_os = "macos") {
            b"data"
        } else {
            b"\xff"
        };
        std::fs::write(root.join(std::ffi::OsStr::from_bytes(raw)), b"\0\xff").unwrap();
        symlink("/outside", root.join("escape")).unwrap();
        let _socket = UnixListener::bind(root.join("socket")).unwrap();
        let mut wire = vec![];
        tree(&root, tmp.path(), false, &mut wire).unwrap();
        let mut r = &wire[..];
        let mut count = 0;
        loop {
            let mut n = [0; 4];
            r.read_exact(&mut n).unwrap();
            let len = u32::from_be_bytes(n) as usize;
            if len == 0 {
                break;
            }
            let e: Entry = serde_json::from_slice(&r[..len]).unwrap();
            r = &r[len..];
            e.id().unwrap();
            assert_eq!(e.error, None);
            if e.body() {
                let (b, tail) = r.split_at(e.size as usize);
                assert_eq!(
                    if e.name_hex == hex::encode(raw) {
                        &b"\0\xff"[..]
                    } else {
                        b"opaque"
                    },
                    b
                );
                assert_eq!(&Sha256::digest(b)[..], &tail[..32]);
                r = &tail[32..];
            }
            if e.kind == Kind::Symlink {
                assert_eq!(e.target_hex, Some(hex::encode("/outside")))
            }
            count += 1;
        }
        assert!(r.is_empty());
        assert_eq!(count, 6);
        project(&root, &tmp.path().join("view")).unwrap();
        assert!(!tmp.path().join("view/nested/.git").exists());
    }
    #[test]
    fn malformed_components_and_shortened_replays_fail_closed() {
        let mut e = Entry {
            kind: Kind::File,
            mode: 0o600,
            size: 1,
            parent: String::new(),
            name_hex: String::new(),
            target_hex: None,
            error: None,
        };
        for bad in ["", ".", "..", "/root", "one/two", "nul\0name"] {
            e.name_hex = hex::encode(bad);
            assert!(e.id().is_err());
        }
        e.name_hex = hex::encode("file");
        e.parent = "abcdef".into();
        assert!(e.id().is_err());
        e.parent.clear();
        e.target_hex = Some("ab".into());
        assert!(e.id().is_err());
        e.target_hex = None;
        e.size = u64::MAX;
        assert!(e.id().is_err());
        let mut short = Frames::start(io::sink(), 2).unwrap();
        short.write_all(b"only one frame").unwrap();
        assert!(short.finish().is_err());
    }

    #[test]
    fn resume_skips_only_verified_blocks() {
        let data = vec![42; BLOCK + 7];
        let mut full = vec![];
        let mut retry = vec![];
        for (out, n) in [(&mut full, 0), (&mut retry, 1)] {
            let mut frames = Frames::start(out, n).unwrap();
            frames.write_all(&data).unwrap();
            frames.finish().unwrap();
        }
        full.drain(44..44 + BLOCK);
        assert_eq!(retry, full);
    }
}
