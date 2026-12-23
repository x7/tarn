use std::collections::VecDeque;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::os::fd::AsRawFd;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, LazyLock, Weak};
use std::time::{Duration, Instant};

use base64::Engine;
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use url::Url;

use crate::bell::Bell;
use crate::host::{Owner, Process, start_thread};
use crate::messages::{Caller, SocketNews, SocketOrder, ToPage};
use crate::net;

const PATIENCE: Duration = Duration::from_secs(15);
const GOODBYE: Duration = Duration::from_secs(3);
const HEAD_LIMIT: usize = 64 * 1024;
const MESSAGE_LIMIT: usize = 32 * 1024 * 1024;
const UNREAD_LIMIT: usize = 8 * 1024 * 1024;
const BLOCK: usize = 16 * 1024;
const SECRET: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
pub const MOST_SOCKETS: usize = 64;

const LOST: u16 = 1006;
const NO_CODE: u16 = 1005;
const BROKEN: u16 = 1002;
const BAD_TEXT: u16 = 1007;
const TOO_BIG: u16 = 1009;

#[allow(deprecated)]
static SECURITY: LazyLock<Arc<ClientConfig>> = LazyLock::new(|| {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let roots = RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    let builder = ClientConfig::builder_with_provider(provider).with_safe_default_protocol_versions().expect("known versions");

    Arc::new(builder.with_root_certificates(roots).with_no_client_auth())
});

pub struct Line {
    orders: Sender<SocketOrder>,
    bell: Bell,
}

impl Drop for Line {
    fn drop(&mut self) {
        self.bell.ring();
    }
}

impl Line {
    pub fn order(&self, order: SocketOrder) {
        let _ = self.orders.send(order);
        self.bell.ring();
    }
}

enum Stream {
    Open(TcpStream),
    Secure(Box<StreamOwned<ClientConnection, TcpStream>>),
}

impl Read for Stream {
    fn read(&mut self, block: &mut [u8]) -> io::Result<usize> {
        match self {
            Stream::Open(stream) => stream.read(block),
            Stream::Secure(stream) => stream.read(block),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        match self {
            Stream::Open(stream) => stream.write(data),
            Stream::Secure(stream) => stream.write(data),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Stream::Open(stream) => stream.flush(),
            Stream::Secure(stream) => stream.flush(),
        }
    }
}

impl Stream {
    fn socket(&self) -> &TcpStream {
        match self {
            Stream::Open(stream) => stream,
            Stream::Secure(stream) => &stream.sock,
        }
    }

    fn has_more_to_send(&self) -> bool {
        match self {
            Stream::Open(_) => false,
            Stream::Secure(stream) => stream.conn.wants_write(),
        }
    }
}

fn failure(reason: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, reason)
}

fn random<const N: usize>() -> [u8; N] {
    use ring::rand::SecureRandom;

    let mut bytes = [0; N];
    ring::rand::SystemRandom::new().fill(&mut bytes).expect("random bytes");

    bytes
}

fn encode(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn expected_answer(key: &str) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, format!("{key}{SECRET}").as_bytes());

    encode(digest.as_ref())
}

pub fn web_address(url: &Url) -> Option<Url> {
    let rest = url.as_str().strip_prefix(url.scheme())?;
    let scheme = match url.scheme() {
        "ws" => "http",
        "wss" => "https",
        _ => return None,
    };

    Url::parse(&format!("{scheme}{rest}")).ok()
}

fn dial(url: &Url) -> io::Result<Stream> {
    let host = url.host_str().ok_or_else(|| failure("no host"))?;
    let port = url.port_or_known_default().unwrap_or(80);
    let name = host.trim_matches(['[', ']']);
    let mut problem = failure("no such server");
    for address in (name, port).to_socket_addrs()? {
        let stream = match TcpStream::connect_timeout(&address, PATIENCE) {
            Ok(stream) => stream,
            Err(error) => {
                problem = error;
                continue;
            }
        };
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(PATIENCE))?;
        stream.set_write_timeout(Some(PATIENCE))?;
        if url.scheme() == "http" {
            return Ok(Stream::Open(stream));
        }

        let name = ServerName::try_from(name.to_string()).map_err(|_| failure("a bad name"))?;
        let connection = ClientConnection::new(SECURITY.clone(), name).map_err(|error| failure(&error.to_string()))?;

        return Ok(Stream::Secure(Box::new(StreamOwned::new(connection, stream))));
    }

    Err(problem)
}

fn is_token(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
}

fn greeting(url: &Url, owner: &Owner, protocols: &[String], key: &str) -> String {
    let host = match (url.host_str().unwrap_or(""), url.port()) {
        (host, Some(port)) => format!("{host}:{port}"),
        (host, None) => host.to_string(),
    };
    let query = url.query().map_or(String::new(), |query| format!("?{query}"));
    let origin = owner.url.origin().ascii_serialization();
    let mut text = format!(
        "GET {}{query} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nOrigin: {origin}\r\n\
         User-Agent: {}\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {key}\r\n",
        url.path(),
        net::USER_AGENT,
    );
    if !protocols.is_empty() {
        text += &format!("Sec-WebSocket-Protocol: {}\r\n", protocols.join(", "));
    }

    let cookies = match owner.is_foreign || !net::same_site(&owner.url, url) {
        true => String::new(),
        false => net::cookie_header(url, false),
    };
    if !cookies.is_empty() {
        text += &format!("Cookie: {cookies}\r\n");
    }

    text + "\r\n"
}

fn read_head(stream: &mut Stream) -> io::Result<(String, Vec<u8>)> {
    let mut data = Vec::new();
    let mut block = [0; 2048];
    loop {
        let count = stream.read(&mut block)?;
        if count == 0 || data.len() > HEAD_LIMIT {
            return Err(failure("the server hung up"));
        }

        data.extend_from_slice(&block[..count]);
        if let Some(end) = data.windows(4).position(|part| part == b"\r\n\r\n") {
            let rest = data.split_off(end + 4);

            return Ok((String::from_utf8_lossy(&data).into_owned(), rest));
        }
    }
}

fn check_head(head: &str, key: &str, protocols: &[String]) -> io::Result<(String, Vec<String>)> {
    let mut lines = head.split("\r\n");
    let status = lines.next().unwrap_or("").split(' ').nth(1).unwrap_or("");
    let fields: Vec<(String, &str)> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim()))
        .collect();
    let field = |name: &str| fields.iter().find(|(known, _)| known == name).map_or("", |(_, value)| *value);
    let is_upgrade = field("upgrade").eq_ignore_ascii_case("websocket") && field("connection").to_ascii_lowercase().contains("upgrade");
    if status != "101" || !is_upgrade || field("sec-websocket-accept") != expected_answer(key) {
        return Err(failure("the server doesn't speak this language"));
    }

    let protocol = field("sec-websocket-protocol").to_string();
    let is_known = protocol.is_empty() || protocols.contains(&protocol);
    if !is_known || !field("sec-websocket-extensions").is_empty() {
        return Err(failure("the server picked something that was not offered"));
    }

    let cookies = fields.iter().filter(|(name, _)| name == "set-cookie").map(|(_, value)| value.to_string());

    Ok((protocol, cookies.collect()))
}

fn pack(kind: u8, data: &[u8], out: &mut VecDeque<u8>) {
    out.push_back(0x80 | kind);
    match data.len() {
        length @ 0..=125 => out.push_back(0x80 | length as u8),
        length @ 126..=0xffff => {
            out.push_back(0x80 | 126);
            out.extend((length as u16).to_be_bytes());
        }
        length => {
            out.push_back(0x80 | 127);
            out.extend((length as u64).to_be_bytes());
        }
    }

    let mask: [u8; 4] = random();
    out.extend(mask);
    out.extend(data.iter().enumerate().map(|(idx, byte)| byte ^ mask[idx % 4]));
}

struct Piece {
    is_last: bool,
    kind: u8,
    data: Vec<u8>,
}

fn unpack(data: &mut Vec<u8>) -> Result<Option<Piece>, u16> {
    if data.len() < 2 {
        return Ok(None);
    }

    let (first, second) = (data[0], data[1]);
    let kind = first & 15;
    let short = (second & 127) as usize;
    let is_control = kind >= 8;
    if first & 0x70 != 0 || second & 0x80 != 0 || is_control && (short > 125 || first & 0x80 == 0) {
        return Err(BROKEN);
    }

    let extra = match short {
        126 => 2,
        127 => 8,
        _ => 0,
    };
    if data.len() < 2 + extra {
        return Ok(None);
    }

    let long = data[2..2 + extra].iter().fold(0u64, |total, byte| total << 8 | *byte as u64);
    let length = match extra {
        0 => short,
        _ => usize::try_from(long).unwrap_or(usize::MAX),
    };
    if length > MESSAGE_LIMIT {
        return Err(TOO_BIG);
    }

    let start = 2 + extra;
    if data.len() < start + length {
        return Ok(None);
    }

    let body = data[start..start + length].to_vec();
    data.drain(..start + length);

    Ok(Some(Piece { is_last: first & 0x80 != 0, kind, data: body }))
}

struct Talk {
    stream: Stream,
    orders: Receiver<SocketOrder>,
    bell: Bell,
    process: Weak<Process>,
    page: u64,
    caller: Caller,
    outgoing: VecDeque<u8>,
    unsent: usize,
    incoming: Vec<u8>,
    message: Option<(u8, Vec<u8>)>,
    unread: usize,
    leaving: Option<Instant>,
    farewell: Option<(u16, String)>,
}

type Ending = (u16, String, bool);

impl Talk {
    fn tell(&self, news: SocketNews) {
        if let Some(process) = self.process.upgrade() {
            process.send(ToPage::Socket { page: self.page, caller: self.caller, news });
        }
    }

    fn say_goodbye(&mut self, code: u16, reason: &str) {
        if self.leaving.is_some() {
            return;
        }

        let mut data = Vec::new();
        if code != NO_CODE {
            data.extend(code.to_be_bytes());
            data.extend(reason.as_bytes());
        }

        pack(8, &data, &mut self.outgoing);
        self.leaving = Some(Instant::now());
    }

    fn follow_orders(&mut self) -> Result<(), Ending> {
        loop {
            match self.orders.try_recv() {
                Ok(SocketOrder::Text(text)) => {
                    self.unsent += text.len();
                    pack(1, text.as_bytes(), &mut self.outgoing);
                }
                Ok(SocketOrder::Bytes(bytes)) => {
                    self.unsent += bytes.len();
                    pack(2, &bytes, &mut self.outgoing);
                }
                Ok(SocketOrder::Close { code, reason }) => self.say_goodbye(code.unwrap_or(NO_CODE), &reason),
                Ok(SocketOrder::Taken(count)) => self.unread = self.unread.saturating_sub(count),
                Ok(SocketOrder::Open { .. }) => {}
                Err(TryRecvError::Empty) => return Ok(()),
                Err(TryRecvError::Disconnected) => return Err((LOST, String::new(), false)),
            }
        }
    }

    fn write(&mut self) -> io::Result<()> {
        while !self.outgoing.is_empty() {
            let count = self.stream.write(self.outgoing.as_slices().0)?;
            self.outgoing.drain(..count);
        }

        self.stream.flush()?;
        if self.unsent > 0 {
            let count = std::mem::take(&mut self.unsent);
            self.tell(SocketNews::Sent(count));
        }

        Ok(())
    }

    fn hear(&mut self, piece: Piece) -> Result<(), Ending> {
        let broken = |code| Err((code, String::new(), false));
        match piece.kind {
            8 => {
                let code = piece.data.first_chunk().map_or(NO_CODE, |code| u16::from_be_bytes(*code));
                let reason = String::from_utf8_lossy(piece.data.get(2..).unwrap_or(&[])).into_owned();
                self.say_goodbye(code, "");
                self.farewell = Some((code, reason));

                return Ok(());
            }
            9 => {
                pack(10, &piece.data, &mut self.outgoing);
                return Ok(());
            }
            10 => return Ok(()),
            _ => {}
        }

        let (kind, mut data) = match (piece.kind, self.message.take()) {
            (0, Some(known)) => known,
            (kind @ (1 | 2), None) => (kind, Vec::new()),
            _ => return broken(BROKEN),
        };
        if data.len() + piece.data.len() > MESSAGE_LIMIT {
            return broken(TOO_BIG);
        }

        data.extend(piece.data);
        if !piece.is_last {
            self.message = Some((kind, data));
            return Ok(());
        }

        self.unread += data.len();
        if kind == 2 {
            self.tell(SocketNews::Bytes(data));
            return Ok(());
        }

        match String::from_utf8(data) {
            Ok(text) => self.tell(SocketNews::Text(text)),
            Err(_) => return broken(BAD_TEXT),
        }

        Ok(())
    }

    fn read(&mut self) -> Result<(), Ending> {
        let lost = (LOST, String::new(), false);
        let mut block = [0; BLOCK];
        loop {
            while let Some(piece) = unpack(&mut self.incoming).map_err(|code| (code, String::new(), false))? {
                self.hear(piece)?;
            }

            if self.unread > UNREAD_LIMIT || self.farewell.is_some() {
                return Ok(());
            }

            match self.stream.read(&mut block) {
                Ok(0) => return Err(lost),
                Ok(count) => self.incoming.extend_from_slice(&block[..count]),
                Err(error) if error.kind() == ErrorKind::WouldBlock => return Ok(()),
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(_) => return Err(lost),
            }
        }
    }

    fn wait(&self) {
        let mut wanted = libc::POLLIN * (self.unread <= UNREAD_LIMIT) as i16;
        if !self.outgoing.is_empty() || self.stream.has_more_to_send() {
            wanted |= libc::POLLOUT;
        }

        let mut places = [
            libc::pollfd { fd: self.stream.socket().as_raw_fd(), events: wanted, revents: 0 },
            libc::pollfd { fd: self.bell.raw(), events: libc::POLLIN, revents: 0 },
        ];
        let patience = self.leaving.map_or(-1, |since| GOODBYE.saturating_sub(since.elapsed()).as_millis() as i32 + 1);
        unsafe { libc::poll(places.as_mut_ptr(), 2, patience) };
        self.bell.quiet();
    }

    fn turn(&mut self) -> Result<(), Ending> {
        self.follow_orders()?;
        self.read()?;
        let written = self.write();
        if written.is_err_and(|error| error.kind() != ErrorKind::WouldBlock) {
            return Err((LOST, String::new(), false));
        }

        if let Some((code, reason)) = self.farewell.take_if(|_| self.outgoing.is_empty()) {
            return Err((code, reason, true));
        }

        match self.leaving.is_some_and(|since| since.elapsed() > GOODBYE) {
            true => Err((LOST, String::new(), false)),
            false => Ok(()),
        }
    }

    fn run(mut self) {
        let ending = loop {
            if let Err(ending) = self.turn() {
                break ending;
            }

            self.wait();
        };
        let (code, reason, is_clean) = ending;
        let has_failed = code != LOST && !is_clean;
        if has_failed {
            self.say_goodbye(code, "");
            let _ = self.write();
        }

        let code = match has_failed { true => LOST, false => code };
        self.tell(SocketNews::Closed { code, reason, is_clean, has_failed });
        if let Some(process) = self.process.upgrade() {
            process.hang_up(self.page, self.caller);
        }
    }
}

pub struct Call {
    pub url: Url,
    pub protocols: Vec<String>,
    pub owner: Owner,
    pub page: u64,
    pub caller: Caller,
}

impl Call {
    fn vet(&self) -> io::Result<Url> {
        let url = web_address(&self.url).ok_or_else(|| failure("not a socket address"))?;
        if self.owner.url.scheme() == "https" && url.scheme() == "http" {
            return Err(failure("a secure page can't use an open connection"));
        }

        let is_named = matches!(self.owner.url.scheme(), "http" | "https" | "file" | "about");
        match is_named && self.protocols.iter().all(|name| is_token(name)) {
            true => Ok(url),
            false => Err(failure("this page can't open connections")),
        }
    }

    fn connect(&self) -> io::Result<(Stream, String, Vec<u8>)> {
        let url = self.vet()?;
        let mut stream = dial(&url)?;
        let key = encode(&random::<16>());
        stream.write_all(greeting(&url, &self.owner, &self.protocols, &key).as_bytes())?;
        stream.flush()?;
        let (head, rest) = read_head(&mut stream)?;
        let (protocol, cookies) = check_head(&head, &key, &self.protocols)?;
        if !self.owner.is_foreign && net::same_site(&self.owner.url, &url) {
            cookies.iter().for_each(|text| net::keep_cookie(&url, text, false));
        }

        stream.socket().set_nonblocking(true)?;

        Ok((stream, protocol, rest))
    }

    pub fn start(self, process: &Arc<Process>) -> Arc<Line> {
        let (orders, queue) = channel();
        let bell = Bell::new();
        let line = Arc::new(Line { orders, bell: bell.clone() });
        let process = Arc::downgrade(process);
        start_thread(move || self.run(process, queue, bell));

        line
    }

    fn run(self, process: Weak<Process>, orders: Receiver<SocketOrder>, bell: Bell) {
        let tell = |news| {
            if let Some(process) = process.upgrade() {
                process.send(ToPage::Socket { page: self.page, caller: self.caller, news });
            }
        };
        let (stream, protocol, incoming) = match self.connect() {
            Ok(ready) => ready,
            Err(error) => {
                if std::env::var_os("TARN_LOG").is_some() {
                    eprintln!("{}: {error}", self.url);
                }

                tell(SocketNews::Closed { code: LOST, reason: String::new(), is_clean: false, has_failed: true });
                if let Some(process) = process.upgrade() {
                    process.hang_up(self.page, self.caller);
                }

                return;
            }
        };
        tell(SocketNews::Opened { protocol });
        let talk = Talk {
            stream,
            orders,
            bell,
            process: process.clone(),
            page: self.page,
            caller: self.caller,
            outgoing: VecDeque::new(),
            unsent: 0,
            incoming,
            message: None,
            unread: 0,
            leaving: None,
            farewell: None,
        };
        talk.run();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_are_checked() {
        let key = "dGhlIHNhbXBsZSBub25jZQ==";
        assert_eq!(expected_answer(key), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
        let head = |accept: &str, extra: &str| {
            format!("HTTP/1.1 101 Switching\r\nUpgrade: websocket\r\nConnection: keep-alive, Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n{extra}\r\n")
        };
        let good = expected_answer(key);
        let chat = ["chat".to_string()];
        assert!(check_head(&head(&good, ""), key, &chat).is_ok());
        assert_eq!(check_head(&head(&good, "Sec-WebSocket-Protocol: chat\r\n"), key, &chat).unwrap().0, "chat");
        assert!(check_head(&head(&good, "Sec-WebSocket-Protocol: other\r\n"), key, &chat).is_err());
        assert!(check_head(&head(&good, "Sec-WebSocket-Extensions: permessage-deflate\r\n"), key, &chat).is_err());
        assert!(check_head(&head("bm8=", ""), key, &chat).is_err());
        assert!(check_head(&head(&good, "").replace("101", "200"), key, &chat).is_err());
    }

    #[test]
    fn pieces_survive_the_trip() {
        for length in [0, 5, 125, 126, 70_000] {
            let mut out = VecDeque::new();
            let body: Vec<u8> = (0..length).map(|idx| idx as u8).collect();
            pack(2, &body, &mut out);
            let mut data: Vec<u8> = out.into();
            assert!(matches!(unpack(&mut data.clone()), Err(BROKEN)), "a server must not mask");

            let start = 2 + match length { 0..=125 => 0, 126..=0xffff => 2, _ => 8 };
            let mask: Vec<u8> = data.drain(start..start + 4).collect();
            data[1] &= 127;
            data[start..].iter_mut().enumerate().for_each(|(idx, byte)| *byte ^= mask[idx % 4]);
            let whole = data.clone();
            for cut in [0, 1, whole.len() - 1] {
                assert!(unpack(&mut whole[..cut].to_vec()).unwrap().is_none());
            }

            let piece = unpack(&mut data).unwrap().unwrap();
            assert_eq!((piece.is_last, piece.kind, piece.data), (true, 2, body));
            assert!(data.is_empty());
        }

        assert!(matches!(unpack(&mut vec![0x82, 127, 255, 0, 0, 0, 0, 0, 0, 0]), Err(TOO_BIG)));
        assert!(matches!(unpack(&mut vec![0x09, 1, 0]), Err(BROKEN)));
    }
}
