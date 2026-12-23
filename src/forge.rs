use std::fs::File;
use std::os::fd::OwnedFd;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::SystemTime;

use ring::digest::{Context, SHA256};

use crate::compiler::{Handed, Outcome, Work, seal};
use crate::host::{Process, start_thread};
use crate::late::Board;
use crate::messages::ToPage;
use crate::net::{cache_dir, keep_file};
use crate::sandbox::{CODE_START, Role, Zygote, has_fixed_size, is_sealed};
use crate::wire::Wire;
use crate::workers::delivered;

pub const CODE_CACHE: &str = "code";
const WORTH_KEEPING: usize = 128 * 1024;
const MOST_KEPT: usize = 200 * 1024 * 1024;
const SMITHS: usize = 3;
const LOST: &str = "the module could not be compiled";

type Reply = Box<dyn FnOnce(Outcome) -> ToPage + Send>;

struct Order {
    process: Weak<Process>,
    work: Work,
    reply: Reply,
}

pub struct Forge {
    orders: Sender<Order>,
}

impl Forge {
    pub fn open(zygote: Arc<Zygote>) -> Forge {
        let (orders, queue) = channel();
        let queue = Arc::new(Mutex::new(queue));
        for _ in 0..SMITHS {
            let (queue, zygote) = (queue.clone(), zygote.clone());
            start_thread(move || work(&queue, &zygote));
        }

        Forge { orders }
    }

    #[cfg(test)]
    pub fn closed() -> Forge {
        Forge { orders: channel().0 }
    }

    pub fn order(&self, process: &Arc<Process>, bytes: Vec<u8>, reply: impl FnOnce(Outcome) -> ToPage + Send + 'static) {
        let order = Order { process: Arc::downgrade(process), work: Work(bytes), reply: Box::new(reply) };
        if let Err(refused) = self.orders.send(order) {
            process.send((refused.0.reply)(Err("the compiler is gone".to_string())));
        }
    }
}

fn next(queue: &Mutex<Receiver<Order>>) -> Option<Order> {
    queue.lock().unwrap().recv().ok()
}

fn work(queue: &Mutex<Receiver<Order>>, zygote: &Zygote) {
    while let Some(Order { process, work, reply }) = next(queue) {
        if process.strong_count() == 0 {
            continue;
        }

        let place = process.upgrade().and_then(|process| shelf(process.site(), &work.0));
        let hand_over = |made: Result<Handed, String>| {
            let Some(process) = process.upgrade() else {
                return;
            };

            match made {
                Ok(code) => process.send_with(reply(Ok(code.size)), [Some(code.file), code.board].into_iter().flatten().collect()),
                Err(reason) => process.send(reply(Err(reason))),
            }
        };

        match place.as_deref().and_then(recall) {
            Some((file, size)) => hand_over(Ok(Handed { file, size, board: None })),
            None => make(zygote, work, place.as_deref(), hand_over),
        }
    }
}

fn machine() -> &'static [u8] {
    static MACHINE: OnceLock<Vec<u8>> = OnceLock::new();

    MACHINE.get_or_init(|| {
        let program = std::env::current_exe().and_then(std::fs::metadata).ok();
        let built = program.and_then(|info| Some((info.len(), info.modified().ok()?)));
        let chip = std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
        let powers = chip.lines().find(|line| line.starts_with("flags") || line.starts_with("Features"));

        format!("{built:?}{powers:?}").into_bytes()
    })
}

fn shelf(site: &str, module: &[u8]) -> Option<PathBuf> {
    if module.len() < WORTH_KEEPING {
        return None;
    }

    let mut sum = Context::new(&SHA256);
    for part in [machine(), site.as_bytes(), module] {
        sum.update(&part.len().to_le_bytes());
        sum.update(part);
    }

    let name: String = sum.finish().as_ref().iter().map(|byte| format!("{byte:02x}")).collect();

    Some(cache_dir().join(CODE_CACHE).join(name))
}

fn recall(place: &Path) -> Option<(OwnedFd, usize)> {
    let image = std::fs::read(place).ok()?;
    let _ = File::open(place).and_then(|file| file.set_modified(SystemTime::now()));

    seal(&image).ok()
}

fn remember(place: &Path, file: &OwnedFd, size: usize) {
    let Ok(file) = file.try_clone().map(File::from) else {
        return;
    };

    let is_whole = file.metadata().is_ok_and(|info| info.len() == CODE_START + size as u64);
    if !is_whole || size > MOST_KEPT {
        return;
    }

    let mut image = vec![0; size];
    if file.read_exact_at(&mut image, CODE_START).is_ok() {
        keep_file(place, &image);
    }
}

fn receive_code(wire: &Wire) -> Result<Handed, String> {
    let received = wire.receive::<Outcome>().map_err(|_| LOST.to_string())?;
    let code = delivered(received.message, received.files)?;

    match is_sealed(&code.file) && code.board.as_ref().is_none_or(has_fixed_size) {
        true => Ok(code),
        false => Err("the compiler sent something odd".to_string()),
    }
}

fn begin(zygote: &Zygote, work: Work) -> Result<(Wire, Handed), String> {
    let wire = zygote.spawn(Role::Compiler).map_err(|_| LOST.to_string())?;
    wire.send(&work, &[]).map_err(|_| LOST.to_string())?;
    drop(work);
    let code = receive_code(&wire)?;

    Ok((wire, code))
}

fn finish(wire: &Wire, place: Option<&Path>, board: &OwnedFd) {
    match (receive_code(wire), place) {
        (Ok(code), Some(place)) => remember(place, &code.file, code.size),
        (Ok(_), None) => {}
        (Err(_), _) => Board::bury(board),
    }
}

fn make(zygote: &Zygote, work: Work, place: Option<&Path>, hand_over: impl FnOnce(Result<Handed, String>)) {
    let (wire, code) = match begin(zygote, work) {
        Ok(begun) => begun,
        Err(reason) => return hand_over(Err(reason)),
    };

    let (file, size) = (code.file.try_clone(), code.size);
    let board = code.board.as_ref().and_then(|board| board.try_clone().ok());
    let is_partial = code.board.is_some();
    hand_over(Ok(code));
    match (board, place, file) {
        (Some(board), ..) => finish(&wire, place, &board),
        (None, Some(place), Ok(file)) if !is_partial => remember(place, &file, size),
        _ => {}
    }
}
