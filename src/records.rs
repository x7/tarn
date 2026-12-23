use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Weak};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use url::Url;

use crate::host::{Process, start_thread};
use crate::messages::{Caller, ToPage};
use crate::net::{data_dir, hash_text};
use crate::vault::{Changes, Vault};

const PLACE: usize = 12;
const RECORDS: u32 = 0;
const COUNTER: u32 = u32::MAX;
const BATCH_LIMIT: usize = 64 * 1024 * 1024;
const REPLY_LIMIT: usize = 64 * 1024 * 1024;
const MOST_TASKS: usize = 4096;

static CLEARED: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Serialize, Deserialize)]
pub struct Entry {
    pub index: u32,
    pub key: Vec<u8>,
    pub is_unique: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Record {
    pub key: Vec<u8>,
    pub primary: Vec<u8>,
    pub value: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Wanted {
    Keys,
    Values,
    Count,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Ask {
    Put { store: u32, key: Option<Vec<u8>>, generates: bool, only_new: bool, value: Vec<u8>, entries: Vec<Entry> },
    Find { store: u32, index: u32, from: Vec<u8>, to: Vec<u8>, backwards: bool, once: bool, count: u32, wanted: Wanted },
    Delete { store: u32, from: Vec<u8>, to: Vec<u8> },
    Fill { store: u32, primary: Vec<u8>, entries: Vec<Entry> },
    Forget { store: u32, index: Option<u32> },
}

#[derive(Debug, Serialize, Deserialize)]
pub enum DataOrder {
    Open { name: String, version: Option<u64> },
    Close,
    Drop { name: String },
    List,
    Begin { connection: u32, stores: Vec<u32>, writes: bool },
    Run { deal: u32, ask: Ask },
    Commit { schema: Option<String> },
    Abort,
    Heard,
    Leave,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum DataNews {
    Opened { version: u64, schema: String, upgrade: Option<u64> },
    Changing { from: u64, to: Option<u64> },
    Blocked { from: u64, to: Option<u64> },
    Dropped { version: u64 },
    Names(Vec<(String, u64)>),
    Key(Vec<u8>),
    Found(Vec<Record>),
    Count(u32),
    Done,
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Who {
    page: u64,
    caller: Caller,
}

impl Who {
    fn asks(self, id: u32) -> Who {
        Who { caller: Caller { id, ..self.caller }, ..self }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Sheet {
    id: u32,
    version: u64,
    schema: String,
}

struct Connection {
    who: Who,
    name: String,
    database: u32,
    version: u64,
}

struct Wish {
    who: Who,
    name: String,
    version: Option<u64>,
    drops: bool,
    unheard: Option<Vec<Who>>,
    is_blocked: bool,
}

#[derive(PartialEq)]
enum Reach {
    Read(Vec<u32>),
    Write(Vec<u32>),
    Whole,
}

impl Reach {
    fn stores(&self) -> &[u32] {
        match self {
            Reach::Read(stores) | Reach::Write(stores) => stores,
            Reach::Whole => &[],
        }
    }

    fn blocks(&self, other: &Reach) -> bool {
        let is_shared = self.stores().iter().any(|store| other.stores().contains(store));
        let only_reads = matches!((self, other), (Reach::Read(_), Reach::Read(_)));

        *self == Reach::Whole || *other == Reach::Whole || is_shared && !only_reads
    }

    fn may_write(&self, store: u32) -> bool {
        match self {
            Reach::Read(_) => false,
            Reach::Write(stores) => stores.contains(&store),
            Reach::Whole => true,
        }
    }

    fn may_read(&self, store: u32) -> bool {
        *self == Reach::Whole || self.stores().contains(&store)
    }
}

enum Step {
    Run(u32, Ask),
    Commit(Option<String>),
}

struct Deal {
    who: Who,
    name: String,
    database: u32,
    reach: Reach,
    upgrade: Option<u64>,
    changes: Changes,
    weight: usize,
    steps: VecDeque<Step>,
}

struct Cabinet {
    process: Weak<Process>,
    path: Option<PathBuf>,
    vault: Vault,
    cleared: u64,
    connections: Vec<Connection>,
    wishes: Vec<Wish>,
    deals: Vec<Deal>,
}

pub type Orders = Sender<(u64, Option<Caller>, DataOrder)>;

fn folder() -> PathBuf {
    data_dir().join("databases")
}

pub fn clear() {
    CLEARED.fetch_add(1, Ordering::SeqCst);
    let _ = std::fs::remove_dir_all(folder());
}

fn place(database: u32, store: u32, index: u32, rest: &[u8]) -> Vec<u8> {
    let mut key = Vec::with_capacity(PLACE + rest.len());
    for part in [database, store, index] {
        key.extend(part.to_be_bytes());
    }

    key.extend(rest);

    key
}

fn after(key: &[u8]) -> Vec<u8> {
    [key, &[0xff]].concat()
}

fn split_value(data: &[u8]) -> (Vec<(u32, Vec<u8>)>, &[u8]) {
    postcard::take_from_bytes(data).unwrap_or_default()
}

fn failed(name: &str) -> DataNews {
    DataNews::Failed(name.to_string())
}

impl Deal {
    fn get(&self, vault: &Vault, key: &[u8]) -> Option<Vec<u8>> {
        match self.changes.get(key) {
            Some(change) => change.clone(),
            None => vault.get(key),
        }
    }

    fn has(&self, vault: &Vault, key: &[u8]) -> bool {
        self.changes.get(key).map_or_else(|| vault.has(key), Option::is_some)
    }

    fn set(&mut self, key: Vec<u8>, value: Option<Vec<u8>>) {
        self.weight += key.len() + value.as_ref().map_or(0, Vec::len);
        self.changes.insert(key, value);
    }

    fn keys<'a>(&'a self, vault: &'a Vault, from: &'a [u8], to: &'a [u8], backwards: bool) -> impl Iterator<Item = &'a [u8]> {
        let span = (std::ops::Bound::Included(from), std::ops::Bound::Excluded(to));
        let old = vault.keys(from, to).filter(|key| !self.changes.contains_key(*key));
        let new = self.changes.range::<[u8], _>(span).filter(|(_, value)| value.is_some()).map(|(key, _)| key.as_slice());
        let (mut old, mut new): (Keys, Keys) = match backwards {
            true => (Box::new(old.rev()), Box::new(new.rev())),
            false => (Box::new(old), Box::new(new)),
        };
        let mut ahead = (old.next(), new.next());

        std::iter::from_fn(move || {
            let takes_old = match ahead {
                (Some(old), Some(new)) => (old < new) != backwards,
                (first, _) => first.is_some(),
            };

            match takes_old {
                true => std::mem::replace(&mut ahead.0, old.next()),
                false => std::mem::replace(&mut ahead.1, new.next()),
            }
        })
    }

    fn remove_record(&mut self, vault: &Vault, store: u32, primary: &[u8]) {
        let home = place(self.database, store, RECORDS, primary);
        let Some(data) = self.get(vault, &home) else {
            return;
        };

        for (index, key) in split_value(&data).0 {
            self.set(place(self.database, store, index, &[&key, primary].concat()), None);
        }

        self.set(home, None);
    }

    fn is_taken(&self, vault: &Vault, store: u32, entry: &Entry, primary: &[u8]) -> bool {
        if !entry.is_unique {
            return false;
        }

        let from = place(self.database, store, entry.index, &entry.key);
        let own = [from.as_slice(), primary].concat();
        let to = after(&from);

        self.keys(vault, &from, &to, false).any(|key| key != own)
    }

    fn write_entries(&mut self, store: u32, primary: &[u8], entries: &[Entry]) {
        for entry in entries {
            let key = place(self.database, store, entry.index, &[&entry.key, primary].concat());
            self.set(key, Some((entry.key.len() as u32).to_le_bytes().to_vec()));
        }
    }

    fn next_key(&mut self, vault: &Vault, store: u32, given: Option<&[u8]>) -> Option<Vec<u8>> {
        let home = place(self.database, store, COUNTER, &[]);
        let known = self.get(vault, &home).and_then(|data| data.try_into().ok()).map_or(1.0, f64::from_le_bytes);
        let limit = (1u64 << 53) as f64;
        let used = match given {
            Some(key) => crate::keys::read_number(key)?.floor().min(limit),
            None => known,
        };
        if given.is_none() && known > limit {
            return None;
        }

        if used >= known {
            self.set(home, Some((used + 1.0).to_le_bytes().to_vec()));
        }

        Some(crate::keys::pack_number(used))
    }

    fn put(&mut self, vault: &Vault, ask: Ask) -> DataNews {
        let Ask::Put { store, key, generates, only_new, value, entries } = ask else {
            return failed("UnknownError");
        };

        let made = match generates {
            true => self.next_key(vault, store, key.as_deref()),
            false => None,
        };
        let Some(primary) = key.or(made) else {
            return failed("ConstraintError");
        };

        let home = place(self.database, store, RECORDS, &primary);
        if only_new && self.has(vault, &home) || entries.iter().any(|entry| self.is_taken(vault, store, entry, &primary)) {
            return failed("ConstraintError");
        }

        if self.weight + value.len() > BATCH_LIMIT {
            return failed("QuotaExceededError");
        }

        self.remove_record(vault, store, &primary);
        self.write_entries(store, &primary, &entries);
        let links: Vec<(u32, Vec<u8>)> = entries.into_iter().map(|entry| (entry.index, entry.key)).collect();
        let head = postcard::to_stdvec(&links).unwrap_or_default();
        self.set(home, Some([head, value].concat()));

        DataNews::Key(primary)
    }

    fn key_end(&self, vault: &Vault, index: u32, raw: &[u8]) -> usize {
        if index == RECORDS {
            return raw.len();
        }

        let length = self.get(vault, raw).and_then(|data| data.try_into().ok()).map_or(0, u32::from_le_bytes) as usize;

        (PLACE + length).min(raw.len())
    }

    fn record(&self, vault: &Vault, store: u32, index: u32, raw: &[u8], wanted: Wanted) -> Record {
        let (key, rest) = raw[PLACE..].split_at(self.key_end(vault, index, raw) - PLACE);
        let primary = match index { RECORDS => key, _ => rest };
        let data = match wanted {
            Wanted::Values => self.get(vault, &place(self.database, store, RECORDS, primary)).unwrap_or_default(),
            _ => Vec::new(),
        };
        let value = split_value(&data).1.to_vec();

        Record { key: key.to_vec(), primary: primary.to_vec(), value }
    }

    fn find(&self, vault: &Vault, ask: Ask) -> DataNews {
        let Ask::Find { store, index, from, to, backwards, once, count, wanted } = ask else {
            return failed("UnknownError");
        };

        let [from, to] = [from, to].map(|rest| place(self.database, store, index, &rest));
        if from > to {
            return match wanted {
                Wanted::Count => DataNews::Count(0),
                _ => DataNews::Found(Vec::new()),
            };
        }

        let keys = self.keys(vault, &from, &to, backwards);
        if wanted == Wanted::Count {
            return DataNews::Count(keys.count() as u32);
        }

        let mut found = Vec::new();
        let mut size = 0;
        let mut last = Vec::new();
        let keys = keys.map(|raw| (self.key_end(vault, index, raw), raw)).filter(|(end, raw)| {
            let is_new = !once || last != raw[..*end];
            last = raw[..*end].to_vec();

            is_new
        });
        for (end, raw) in keys.take(count as usize) {
            let first = match once && backwards {
                true => self.keys(vault, &raw[..end], raw, false).next().unwrap_or(raw),
                false => raw,
            };
            let record = self.record(vault, store, index, first, wanted);
            size += record.key.len() + record.primary.len() + record.value.len();
            if size > REPLY_LIMIT {
                return failed("UnknownError");
            }

            found.push(record);
        }

        DataNews::Found(found)
    }

    fn forget(&mut self, vault: &Vault, store: u32, index: Option<u32>) {
        let from = place(self.database, store, index.unwrap_or(0), &[]);
        let to = match index {
            Some(index) => after(&place(self.database, store, index, &[])),
            None => after(&place(self.database, store, u32::MAX, &[])),
        };
        let keys: Vec<Vec<u8>> = self.keys(vault, &from, &to, false).map(<[u8]>::to_vec).collect();
        keys.into_iter().for_each(|key| self.set(key, None));
    }

    fn run(&mut self, vault: &Vault, ask: Ask) -> DataNews {
        let (store, writes) = match &ask {
            Ask::Find { store, .. } => (*store, false),
            Ask::Put { store, .. } | Ask::Delete { store, .. } | Ask::Fill { store, .. } | Ask::Forget { store, .. } => (*store, true),
        };
        if !self.reach.may_read(store) || writes && !self.reach.may_write(store) {
            return failed("ReadOnlyError");
        }

        match ask {
            Ask::Put { .. } => self.put(vault, ask),
            Ask::Find { .. } => self.find(vault, ask),
            Ask::Delete { from, to, .. } => {
                let [from, to] = [from, to].map(|rest| place(self.database, store, RECORDS, &rest));
                let keys: Vec<Vec<u8>> = match from <= to {
                    true => self.keys(vault, &from, &to, false).map(|key| key[PLACE..].to_vec()).collect(),
                    false => Vec::new(),
                };
                keys.iter().for_each(|key| self.remove_record(vault, store, key));

                DataNews::Done
            }
            Ask::Fill { primary, entries, .. } => {
                if entries.iter().any(|entry| self.is_taken(vault, store, entry, &primary)) {
                    return failed("ConstraintError");
                }

                let home = place(self.database, store, RECORDS, &primary);
                let data = self.get(vault, &home).unwrap_or_default();
                let (mut links, value) = split_value(&data);
                links.extend(entries.iter().map(|entry| (entry.index, entry.key.clone())));
                let head = postcard::to_stdvec(&links).unwrap_or_default();
                self.set(home, Some([&head, value].concat()));
                self.write_entries(store, &primary, &entries);

                DataNews::Done
            }
            Ask::Forget { index, .. } => {
                self.forget(vault, store, index);

                DataNews::Done
            }
        }
    }
}

type Keys<'a> = Box<dyn Iterator<Item = &'a [u8]> + 'a>;

fn sheet_key(name: &str) -> Vec<u8> {
    place(0, 0, 0, name.as_bytes())
}

impl Cabinet {
    fn tell(&self, who: Who, news: DataNews) {
        if let Some(process) = self.process.upgrade() {
            process.send(ToPage::Data { page: who.page, caller: who.caller, news });
        }
    }

    fn sheet(&self, name: &str) -> Option<Sheet> {
        self.vault.get(&sheet_key(name)).and_then(|data| postcard::from_bytes(&data).ok())
    }

    fn sheets(&self) -> Vec<(String, Sheet)> {
        let (from, to) = (sheet_key(""), after(&sheet_key("")));
        let named = |key: &[u8]| {
            let name = String::from_utf8_lossy(&key[PLACE..]).into_owned();
            let sheet = self.sheet(&name)?;

            Some((name, sheet))
        };

        self.vault.keys(&from, &to).filter_map(named).collect()
    }

    fn reset_if_cleared(&mut self) {
        let cleared = CLEARED.load(Ordering::SeqCst);
        if self.cleared == cleared {
            return;
        }

        self.cleared = cleared;
        for deal in std::mem::take(&mut self.deals) {
            self.tell(deal.who, failed("AbortError"));
        }

        self.connections.clear();
        self.wishes.clear();
        if let Ok(vault) = Vault::open(self.path.clone()) {
            self.vault = vault;
        }
    }

    fn hear(&mut self, who: Who, order: DataOrder) {
        match order {
            DataOrder::Open { name, version } => {
                self.wishes.push(Wish { who, name, version, drops: false, unheard: None, is_blocked: false });
            }
            DataOrder::Drop { name } => {
                self.wishes.push(Wish { who, name, version: None, drops: true, unheard: None, is_blocked: false });
            }
            DataOrder::Close => self.connections.retain(|connection| connection.who != who),
            DataOrder::List => {
                let names = self.sheets().into_iter().map(|(name, sheet)| (name, sheet.version)).collect();
                self.tell(who, DataNews::Names(names));
            }
            DataOrder::Begin { connection, stores, writes } => self.begin(who, who.asks(connection), stores, writes),
            DataOrder::Run { deal, ask } => self.add_step(who.asks(deal), Step::Run(who.caller.id, ask), who),
            DataOrder::Commit { schema } => self.add_step(who, Step::Commit(schema), who),
            DataOrder::Abort => {
                let upgrades = self.deals.iter().any(|deal| deal.who == who && deal.upgrade.is_some());
                self.deals.retain(|deal| deal.who != who);
                if upgrades {
                    self.connections.retain(|connection| connection.who != who);
                }
            }
            DataOrder::Heard => {
                self.wishes.iter_mut().filter_map(|wish| wish.unheard.as_mut()).for_each(|asked| asked.retain(|known| *known != who));
            }
            DataOrder::Leave => self.leave(who.page, Some(who.caller.worker)),
        }
    }

    fn leave(&mut self, page: u64, worker: Option<u32>) {
        let stays = |who: &Who| who.page != page || worker.is_some_and(|worker| who.caller.worker != worker);
        self.connections.retain(|connection| stays(&connection.who));
        self.wishes.retain(|wish| stays(&wish.who));
        self.deals.retain(|deal| stays(&deal.who));
    }

    fn begin(&mut self, who: Who, connection: Who, stores: Vec<u32>, writes: bool) {
        let Some(connection) = self.connections.iter().find(|known| known.who == connection) else {
            self.tell(who, failed("InvalidStateError"));
            return;
        };

        if self.deals.len() >= MOST_TASKS {
            self.tell(who, failed("AbortError"));
            return;
        }

        let reach = match writes {
            true => Reach::Write(stores),
            false => Reach::Read(stores),
        };
        self.deals.push(Deal {
            who,
            name: connection.name.clone(),
            database: connection.database,
            reach,
            upgrade: None,
            changes: Changes::new(),
            weight: 0,
            steps: VecDeque::new(),
        });
    }

    fn add_step(&mut self, deal: Who, step: Step, asker: Who) {
        match self.deals.iter_mut().find(|known| known.who == deal) {
            Some(deal) => deal.steps.push_back(step),
            None => self.tell(asker, failed("AbortError")),
        }
    }

    fn grant(&mut self, at: usize) -> bool {
        let wish = &self.wishes[at];
        let (who, name) = (wish.who, wish.name.clone());
        if self.wishes[..at].iter().any(|earlier| earlier.name == name) {
            return false;
        }

        if self.deals.iter().any(|deal| deal.name == name && deal.upgrade.is_some()) {
            return false;
        }

        let sheet = self.sheet(&name);
        let version = sheet.as_ref().map_or(0, |sheet| sheet.version);
        let target = wish.version.unwrap_or(version.max(1));
        if !wish.drops && target < version {
            self.tell(who, failed("VersionError"));
            return true;
        }

        if !wish.drops && target == version {
            let sheet = sheet.expect("a known version");
            self.connections.push(Connection { who, name, database: sheet.id, version });
            self.tell(who, DataNews::Opened { version, schema: sheet.schema, upgrade: None });
            return true;
        }

        let to = (!wish.drops).then_some(target);
        if self.connections.iter().any(|connection| connection.name == name) {
            self.warn(at, version, to);
            return false;
        }

        match to {
            Some(target) => self.upgrade(who, name, sheet, target),
            None => self.drop_database(who, &name, sheet),
        }

        true
    }

    fn warn(&mut self, at: usize, from: u64, to: Option<u64>) {
        let wish = &self.wishes[at];
        let open: Vec<&Connection> = self.connections.iter().filter(|connection| connection.name == wish.name).collect();
        let Some(unheard) = &wish.unheard else {
            open.iter().for_each(|connection| self.tell(connection.who, DataNews::Changing { from: connection.version, to }));
            let asked = open.iter().map(|connection| connection.who).collect();
            self.wishes[at].unheard = Some(asked);
            return;
        };

        let is_waiting = open.iter().any(|connection| unheard.contains(&connection.who));
        if !is_waiting && !wish.is_blocked {
            self.tell(wish.who, DataNews::Blocked { from, to });
            self.wishes[at].is_blocked = true;
        }
    }

    fn upgrade(&mut self, who: Who, name: String, sheet: Option<Sheet>, target: u64) {
        let sheet = sheet.unwrap_or_else(|| {
            let taken = self.sheets().into_iter().map(|(_, sheet)| sheet.id).max().unwrap_or(0);

            Sheet { id: taken + 1, version: 0, schema: String::new() }
        });
        self.connections.push(Connection { who, name: name.clone(), database: sheet.id, version: target });
        self.deals.push(Deal {
            who,
            name,
            database: sheet.id,
            reach: Reach::Whole,
            upgrade: Some(target),
            changes: Changes::new(),
            weight: 0,
            steps: VecDeque::new(),
        });
        self.tell(who, DataNews::Opened { version: sheet.version, schema: sheet.schema, upgrade: Some(target) });
    }

    fn drop_database(&mut self, who: Who, name: &str, sheet: Option<Sheet>) {
        let version = sheet.as_ref().map_or(0, |sheet| sheet.version);
        if let Some(sheet) = sheet {
            let from = place(sheet.id, 0, 0, &[]);
            let to = after(&place(sheet.id, u32::MAX, u32::MAX, &[]));
            let mut changes: Changes = self.vault.keys(&from, &to).map(|key| (key.to_vec(), None)).collect();
            changes.insert(sheet_key(name), None);
            let _ = self.vault.commit(changes);
        }

        self.tell(who, DataNews::Dropped { version });
    }

    fn next_ready(&self) -> Option<usize> {
        (0..self.deals.len()).find(|at| {
            let deal = &self.deals[*at];
            let is_free = |earlier: &Deal| earlier.name != deal.name || !earlier.reach.blocks(&deal.reach);

            !deal.steps.is_empty() && self.deals[..*at].iter().all(is_free)
        })
    }

    fn finish(&mut self, at: usize, schema: Option<String>) {
        let mut deal = self.deals.remove(at);
        if let Some(version) = deal.upgrade {
            let sheet = Sheet { id: deal.database, version, schema: schema.unwrap_or_default() };
            deal.changes.insert(sheet_key(&deal.name), postcard::to_stdvec(&sheet).ok());
        }

        let news = match self.vault.commit(deal.changes) {
            Ok(()) => DataNews::Done,
            Err(_) => failed("QuotaExceededError"),
        };
        if deal.upgrade.is_some() && matches!(news, DataNews::Failed(_)) {
            self.connections.retain(|connection| connection.who != deal.who);
        }

        self.tell(deal.who, news);
    }

    fn settle(&mut self) {
        loop {
            while let Some(at) = (0..self.wishes.len()).find(|at| self.grant(*at)) {
                self.wishes.remove(at);
            }

            let Some(at) = self.next_ready() else {
                return;
            };

            let deal = &mut self.deals[at];
            match deal.steps.pop_front() {
                Some(Step::Run(id, ask)) => {
                    let (who, news) = (deal.who.asks(id), deal.run(&self.vault, ask));
                    self.tell(who, news);
                }
                Some(Step::Commit(schema)) => self.finish(at, schema),
                None => {}
            }
        }
    }
}

fn path_for(url: &Url) -> Option<PathBuf> {
    let name = format!("{:016x}", hash_text(&url.origin().ascii_serialization()));

    matches!(url.scheme(), "http" | "https").then(|| folder().join(name))
}

pub fn start(process: &Arc<Process>, url: &Url) -> Orders {
    let (orders, queue): (Orders, Receiver<_>) = channel();
    let (process, path) = (Arc::downgrade(process), path_for(url));
    start_thread(move || {
        let Ok(vault) = Vault::open(path.clone()) else {
            return;
        };

        let cleared = CLEARED.load(Ordering::SeqCst);
        let mut cabinet = Cabinet { process, path, vault, cleared, connections: Vec::new(), wishes: Vec::new(), deals: Vec::new() };
        for (page, caller, order) in queue {
            cabinet.reset_if_cleared();
            match caller {
                Some(caller) => cabinet.hear(Who { page, caller }, order),
                None => cabinet.leave(page, None),
            }

            cabinet.settle();
        }
    });

    orders
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::pack_number;

    fn cabinet() -> Cabinet {
        Cabinet {
            process: Weak::new(),
            path: None,
            vault: Vault::open(None).unwrap(),
            cleared: CLEARED.load(Ordering::SeqCst),
            connections: Vec::new(),
            wishes: Vec::new(),
            deals: Vec::new(),
        }
    }

    fn who(id: u32) -> Who {
        Who { page: 1, caller: Caller { worker: 0, id } }
    }

    fn deal(name: &str, id: u32) -> Deal {
        Deal {
            who: who(id),
            name: name.to_string(),
            database: 1,
            reach: Reach::Write(vec![1]),
            upgrade: None,
            changes: Changes::new(),
            weight: 0,
            steps: VecDeque::new(),
        }
    }

    fn put(key: Option<f64>, value: &[u8], email: &[u8], only_new: bool) -> Ask {
        let entries = vec![Entry { index: 1, key: crate::keys::pack_text(email), is_unique: true }];

        Ask::Put { store: 1, key: key.map(pack_number), generates: true, only_new, value: value.to_vec(), entries }
    }

    fn values(news: DataNews) -> Vec<Vec<u8>> {
        match news {
            DataNews::Found(records) => records.into_iter().map(|record| record.value).collect(),
            other => panic!("{other:?}"),
        }
    }

    fn find(index: u32, backwards: bool) -> Ask {
        Ask::Find { store: 1, index, from: Vec::new(), to: vec![0xff], backwards, once: false, count: 10, wanted: Wanted::Values }
    }

    #[test]
    fn deals_see_their_own_changes_and_keep_indexes_right() {
        let mut vault = Vault::open(None).unwrap();
        let mut first = deal("d", 1);
        assert!(matches!(first.run(&vault, put(None, b"one", b"z", true)), DataNews::Key(key) if key == pack_number(1.0)));
        assert!(matches!(first.run(&vault, put(Some(7.0), b"seven", b"m", true)), DataNews::Key(_)));
        assert!(matches!(first.run(&vault, put(None, b"eight", b"a", true)), DataNews::Key(key) if key == pack_number(8.0)));
        assert!(matches!(first.run(&vault, put(None, b"twin", b"a", true)), DataNews::Failed(_)), "the index is unique");
        assert!(matches!(first.run(&vault, put(Some(7.0), b"again", b"q", true)), DataNews::Failed(_)), "the key is taken");
        vault.commit(std::mem::take(&mut first.changes)).unwrap();

        let mut second = deal("d", 2);
        second.run(&vault, put(Some(7.0), b"SEVEN", b"b", false));
        assert_eq!(values(second.run(&vault, find(1, false))), [b"eight".to_vec(), b"SEVEN".to_vec(), b"one".to_vec()]);
        assert_eq!(values(second.run(&vault, find(0, true))), [b"eight".to_vec(), b"SEVEN".to_vec(), b"one".to_vec()]);
        second.run(&vault, Ask::Delete { store: 1, from: pack_number(1.0), to: after(&pack_number(7.0)) });
        assert_eq!(values(second.run(&vault, find(1, false))), [b"eight".to_vec()]);
        assert_eq!(values(first.run(&vault, find(1, false))).len(), 3, "nothing leaks before it is committed");

        let mut reader = deal("d", 3);
        reader.reach = Reach::Read(vec![1]);
        assert!(matches!(reader.run(&vault, put(None, b"x", b"x", false)), DataNews::Failed(_)));
    }

    #[test]
    fn upgrades_wait_until_everyone_has_left() {
        let mut cabinet = cabinet();
        let open = |version| DataOrder::Open { name: "d".to_string(), version };
        cabinet.hear(who(1), open(Some(1)));
        cabinet.settle();
        cabinet.hear(who(1), DataOrder::Commit { schema: Some("{}".to_string()) });
        cabinet.settle();
        assert_eq!((cabinet.sheets().len(), cabinet.connections.len()), (1, 1));

        cabinet.hear(who(2), open(Some(2)));
        cabinet.settle();
        assert_eq!((cabinet.wishes.len(), cabinet.deals.len()), (1, 0), "the first one is still open");
        cabinet.hear(who(1), DataOrder::Close);
        cabinet.settle();
        assert_eq!((cabinet.wishes.len(), cabinet.deals.len()), (0, 1));
        cabinet.hear(who(2), DataOrder::Abort);
        cabinet.settle();
        assert_eq!(cabinet.sheet("d").unwrap().version, 1, "an aborted upgrade changes nothing");
        assert!(cabinet.connections.is_empty());
    }

    #[test]
    fn writers_wait_for_each_other() {
        let mut cabinet = cabinet();
        cabinet.connections.push(Connection { who: who(1), name: "d".to_string(), database: 1, version: 1 });
        for (id, writes) in [(2, false), (3, true), (4, false)] {
            cabinet.hear(who(id), DataOrder::Begin { connection: 1, stores: vec![1], writes });
        }

        cabinet.hear(who(9), DataOrder::Run { deal: 3, ask: put(None, b"v", b"e", true) });
        cabinet.hear(who(10), DataOrder::Run { deal: 4, ask: find(0, false) });
        cabinet.settle();
        assert_eq!(cabinet.deals[1].steps.len() + cabinet.deals[2].steps.len(), 2, "both wait for the first reader");
        cabinet.hear(who(2), DataOrder::Commit { schema: None });
        cabinet.settle();
        assert_eq!((cabinet.deals[0].steps.len(), cabinet.deals[1].steps.len()), (0, 1));
        cabinet.hear(who(3), DataOrder::Commit { schema: None });
        cabinet.settle();
        assert!(cabinet.deals[0].steps.is_empty());
    }
}
