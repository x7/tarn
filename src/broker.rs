use std::cell::RefCell;
use std::collections::VecDeque;
use std::os::fd::{OwnedFd, RawFd};
use std::rc::Rc;
use std::sync::Arc;

use tiny_skia::Pixmap;

use crate::messages::{Answer, FromPage, Parcel, Purpose, Question, ToPage};
use crate::net::{Request, Response, data_url};
use crate::wire::{Wire, wait};

pub struct DecodeJob {
    pub page: u64,
    pub url: String,
    pub bytes: Arc<[u8]>,
    pub width: u32,
    pub height: u32,
}

pub struct Decoded {
    pub page: u64,
    pub url: String,
    pub width: u32,
    pub height: u32,
    pub image: Option<Pixmap>,
}

pub enum Job {
    Tell(FromPage),
    Decode(DecodeJob),
    Cast { page: u64, name: String, parcel: Parcel },
    Arrived { page: u64, purpose: Purpose, result: Result<Response, String> },
}

#[derive(Clone, Default)]
pub struct Outbox {
    jobs: Rc<RefCell<VecDeque<Job>>>,
}

impl Outbox {
    pub fn tell(&self, message: FromPage) {
        self.jobs.borrow_mut().push_back(Job::Tell(message));
    }

    pub fn decode(&self, job: DecodeJob) {
        self.jobs.borrow_mut().push_back(Job::Decode(job));
    }

    pub fn cast(&self, page: u64, name: String, parcel: Parcel) {
        self.jobs.borrow_mut().push_back(Job::Cast { page, name, parcel });
    }

    pub fn arrive(&self, page: u64, purpose: Purpose, result: Result<Response, String>) {
        self.jobs.borrow_mut().push_back(Job::Arrived { page, purpose, result });
    }

    pub fn fetch(&self, page: u64, purpose: Purpose, request: Request) {
        if request.url.scheme() == "data" {
            self.arrive(page, purpose, data_url(&request.url).map_err(|error| error.to_string()));
            return;
        }

        self.tell(FromPage::Fetch { page, purpose, request });
    }

    pub fn flush(&self) {
        let jobs = self.jobs.take();
        let (told, rest): (VecDeque<Job>, VecDeque<Job>) = jobs.into_iter().partition(|job| matches!(job, Job::Tell(_)));
        self.jobs.replace(rest);
        for job in told {
            if let Job::Tell(message) = job {
                send(&message);
            }
        }
    }

    pub fn take(&self) -> Option<Job> {
        self.jobs.borrow_mut().pop_front()
    }
}

type Incoming = (ToPage, Vec<OwnedFd>);

struct Broker {
    wire: Wire,
    waiting: VecDeque<Incoming>,
}

thread_local! {
    static BROKER: RefCell<Option<Broker>> = const { RefCell::new(None) };
}

pub fn connect(wire: Wire) {
    BROKER.set(Some(Broker { wire, waiting: VecDeque::new() }));
}

pub fn is_connected() -> bool {
    BROKER.with_borrow(Option::is_some)
}

fn quit() -> ! {
    unsafe { libc::_exit(0) }
}

impl Broker {
    fn read(&self) -> Incoming {
        match self.wire.receive::<ToPage>() {
            Ok(received) => (received.message, received.files),
            Err(_) => quit(),
        }
    }
}

pub fn send(message: &FromPage) {
    let sent = BROKER.with_borrow(|broker| broker.as_ref().is_none_or(|broker| broker.wire.send(message, &[]).is_ok()));
    if !sent {
        quit();
    }
}

pub fn ask(question: Question) -> Option<(Answer, Vec<OwnedFd>)> {
    BROKER.with_borrow_mut(|broker| {
        let broker = broker.as_mut()?;
        if broker.wire.send(&FromPage::Ask(question), &[]).is_err() {
            quit();
        }

        loop {
            match broker.read() {
                (ToPage::Answer(answer), files) => return Some((answer, files)),
                other => broker.waiting.push_back(other),
            }
        }
    })
}

pub fn wait_for_message(bell: RawFd, timeout: i32) {
    let wire = BROKER.with_borrow(|broker| {
        let broker = broker.as_ref()?;

        broker.waiting.is_empty().then(|| broker.wire.raw())
    });
    if let Some(wire) = wire {
        wait(&[wire, bell], timeout);
    }
}

pub fn next_message() -> Option<Incoming> {
    BROKER.with_borrow_mut(|broker| {
        let broker = broker.as_mut()?;
        if let Some(message) = broker.waiting.pop_front() {
            return Some(message);
        }

        wait(&[broker.wire.raw()], 0)[0].then(|| broker.read())
    })
}
