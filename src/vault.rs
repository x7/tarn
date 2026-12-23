use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, ErrorKind, Read};
use std::ops::Bound;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::net::hash_bytes;

const MARK: &[u8; 8] = b"TARNDB1\n";
const HEAD: usize = 12;
const PART: usize = 9;
const SMALL: usize = 32;
const BATCH_LIMIT: usize = 96 * 1024 * 1024;
const SPARE: u64 = 1024 * 1024;
const LOCK_PATIENCE: Duration = Duration::from_secs(2);
pub const VAULT_LIMIT: u64 = 256 * 1024 * 1024;

const PUT: u8 = 1;
const REMOVE: u8 = 2;

pub type Changes = BTreeMap<Vec<u8>, Option<Vec<u8>>>;

enum Spot {
    Here(Box<[u8]>),
    Disk { at: u64, length: u32 },
}

pub struct Vault {
    file: File,
    path: Option<PathBuf>,
    index: BTreeMap<Vec<u8>, Spot>,
    end: u64,
    live: u64,
}

fn weight(key: &[u8], value: usize) -> u64 {
    (PART + key.len() + value) as u64
}

fn put_part(out: &mut Vec<u8>, key: &[u8], value: Option<&[u8]>) {
    let body = value.unwrap_or(&[]);
    out.push(match value.is_some() {
        true => PUT,
        false => REMOVE,
    });
    out.extend((key.len() as u32).to_le_bytes());
    out.extend((body.len() as u32).to_le_bytes());
    out.extend(key);
    out.extend(body);
}

fn sealed(mut batch: Vec<u8>) -> Vec<u8> {
    let length = (batch.len() - HEAD) as u32;
    let check = hash_bytes(&batch[HEAD..]);
    batch[..4].copy_from_slice(&length.to_le_bytes());
    batch[4..HEAD].copy_from_slice(&check.to_le_bytes());

    batch
}

fn number(bytes: &[u8]) -> usize {
    u32::from_le_bytes(bytes.try_into().unwrap_or_default()) as usize
}

fn lock(file: &File) -> bool {
    let since = Instant::now();
    while since.elapsed() < LOCK_PATIENCE {
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return true;
        }

        std::thread::sleep(Duration::from_millis(20));
    }

    false
}

fn private_file(path: &Path) -> io::Result<File> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }

    std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).mode(0o600).open(path)
}

fn passing_file() -> io::Result<File> {
    let file = unsafe { libc::memfd_create(c"tarn-data".as_ptr(), libc::MFD_CLOEXEC) };

    match file < 0 {
        true => Err(io::Error::last_os_error()),
        false => Ok(unsafe { File::from_raw_fd(file) }),
    }
}

impl Vault {
    pub fn open(path: Option<PathBuf>) -> io::Result<Vault> {
        let kept = path.and_then(|path| private_file(&path).ok().filter(lock).map(|file| (file, path)));
        let (file, path) = match kept {
            Some((file, path)) => (file, Some(path)),
            None => (passing_file()?, None),
        };
        let mut vault = Vault { file, path, index: BTreeMap::new(), end: MARK.len() as u64, live: 0 };
        vault.load()?;
        vault.tidy()?;

        Ok(vault)
    }

    fn load(&mut self) -> io::Result<()> {
        let mut mark = [0; MARK.len()];
        let has_mark = self.file.read_exact(&mut mark).is_ok() && &mark == MARK;
        if !has_mark {
            self.file.set_len(0)?;
            return self.file.write_all_at(MARK, 0);
        }

        let mut reader = io::BufReader::with_capacity(256 * 1024, self.file.try_clone()?);
        let mut head = [0; HEAD];
        while reader.read_exact(&mut head).is_ok() {
            let length = number(&head[..4]);
            let mut batch = vec![0; length.min(BATCH_LIMIT)];
            let is_whole = length <= BATCH_LIMIT && reader.read_exact(&mut batch).is_ok();
            if !is_whole || hash_bytes(&batch).to_le_bytes() != head[4..] {
                break;
            }

            let start = self.end + HEAD as u64;
            self.adopt(&batch, start);
            self.end = start + length as u64;
        }

        self.file.set_len(self.end)
    }

    fn adopt(&mut self, batch: &[u8], start: u64) {
        let mut at = 0;
        while let Some(head) = batch.get(at..at + PART) {
            let (key_length, length) = (number(&head[1..5]), number(&head[5..9]));
            let from = at + PART + key_length;
            let (Some(key), Some(value)) = (batch.get(at + PART..from), batch.get(from..from + length)) else {
                return;
            };

            let spot = match head[0] == PUT {
                true if length <= SMALL => Some(Spot::Here(value.into())),
                true => Some(Spot::Disk { at: start + from as u64, length: length as u32 }),
                false => None,
            };
            self.place(key, spot);
            at = from + length;
        }
    }

    fn place(&mut self, key: &[u8], spot: Option<Spot>) {
        let size = |spot: &Spot| match spot {
            Spot::Here(value) => value.len(),
            Spot::Disk { length, .. } => *length as usize,
        };
        let added = spot.as_ref().map_or(0, |spot| weight(key, size(spot)));
        let old = match spot {
            Some(spot) => self.index.insert(key.to_vec(), spot),
            None => self.index.remove(key),
        };
        let removed = old.map_or(0, |spot| weight(key, size(&spot)));
        self.live = self.live + added - removed;
    }

    pub fn get(&self, key: &[u8]) -> Option<Vec<u8>> {
        match self.index.get(key)? {
            Spot::Here(value) => Some(value.to_vec()),
            Spot::Disk { at, length } => {
                let mut value = vec![0; *length as usize];
                self.file.read_exact_at(&mut value, *at).ok()?;

                Some(value)
            }
        }
    }

    pub fn has(&self, key: &[u8]) -> bool {
        self.index.contains_key(key)
    }

    pub fn keys(&self, from: &[u8], to: &[u8]) -> impl DoubleEndedIterator<Item = &[u8]> {
        self.index.range::<[u8], _>((Bound::Included(from), Bound::Excluded(to))).map(|(key, _)| key.as_slice())
    }

    fn append(&mut self, batch: Vec<u8>) -> io::Result<()> {
        let batch = sealed(batch);
        self.file.write_all_at(&batch, self.end)?;
        self.adopt(&batch[HEAD..], self.end + HEAD as u64);
        self.end += batch.len() as u64;

        Ok(())
    }

    pub fn commit(&mut self, changes: Changes) -> io::Result<()> {
        let added: u64 = changes.iter().filter_map(|(key, value)| Some(weight(key, value.as_ref()?.len()))).sum();
        if self.live + added > VAULT_LIMIT {
            return Err(ErrorKind::StorageFull.into());
        }

        let mut batch = vec![0; HEAD];
        for (key, value) in changes {
            if value.is_none() && !self.has(&key) {
                continue;
            }

            put_part(&mut batch, &key, value.as_deref());
        }

        if batch.len() > HEAD {
            self.append(batch)?;
        }

        self.tidy()
    }

    fn tidy(&mut self) -> io::Result<()> {
        if self.end < SPARE || self.live * 2 > self.end {
            return Ok(());
        }

        let path = self.path.as_ref().map(|path| path.with_extension("tmp"));
        let file = match &path {
            Some(path) => private_file(path)?,
            None => passing_file()?,
        };
        file.set_len(0)?;
        file.write_all_at(MARK, 0)?;
        lock(&file);
        let mut fresh = Vault { file, path: self.path.clone(), index: BTreeMap::new(), end: MARK.len() as u64, live: 0 };
        let mut batch = vec![0; HEAD];
        for key in self.index.keys() {
            put_part(&mut batch, key, self.get(key).as_deref());
            if batch.len() as u64 > SPARE {
                fresh.append(std::mem::replace(&mut batch, vec![0; HEAD]))?;
            }
        }

        fresh.append(batch)?;
        if let Some((from, to)) = path.zip(self.path.as_ref()) {
            std::fs::rename(from, to)?;
        }

        *self = fresh;

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(key: &str, value: Option<&[u8]>) -> Changes {
        Changes::from([(key.as_bytes().to_vec(), value.map(<[u8]>::to_vec))])
    }

    #[test]
    fn what_is_written_is_found_again() {
        let path = std::env::temp_dir().join(format!("tarn-vault-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let big = vec![7; 5000];
        let mut vault = Vault::open(Some(path.clone())).unwrap();
        vault.commit(change("a", Some(b"1"))).unwrap();
        vault.commit(change("b", Some(&big))).unwrap();
        vault.commit(change("c", Some(b"3"))).unwrap();
        vault.commit(change("a", None)).unwrap();
        let end = vault.end;
        drop(vault);

        let mut vault = Vault::open(Some(path.clone())).unwrap();
        assert_eq!((vault.get(b"a"), vault.get(b"b"), vault.end), (None, Some(big.clone()), end));
        assert_eq!(vault.keys(b"a", b"c").collect::<Vec<_>>(), [b"b"]);
        vault.commit(change("d", Some(b"4"))).unwrap();
        drop(vault);

        let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_len(std::fs::metadata(&path).unwrap().len() - 1).unwrap();
        drop(file);
        let mut vault = Vault::open(Some(path.clone())).unwrap();
        assert_eq!((vault.get(b"d"), vault.get(b"c")), (None, Some(b"3".to_vec())), "a torn write is left out");

        for _ in 0..500 {
            vault.commit(change("b", Some(&big))).unwrap();
        }

        assert!(vault.end < 2 * SPARE, "old values are thrown away");
        drop(vault);
        assert_eq!(Vault::open(Some(path.clone())).unwrap().get(b"b"), Some(big));
        let _ = std::fs::remove_file(path);
    }
}
