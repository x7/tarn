use serde::{Deserialize, Serialize};
use url::Url;

use crate::canvas::Rect;
use crate::compiler::Outcome;
use crate::dom::NodeId;
use crate::reels::ReelOrder;
use crate::media::News;
use crate::net::{Request, Response};
use crate::records::{DataNews, DataOrder};
use crate::style::Viewport;

pub const SPARE_IDS: u64 = 1 << 20;

#[derive(Clone, Copy, PartialEq, Debug, Default, Serialize, Deserialize)]
pub enum Pointer {
    #[default]
    Arrow,
    Hand,
    Text,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Purpose {
    Sheet(usize),
    Import(usize),
    Script(usize),
    Module(String),
    Image(String),
    Font(usize),
    Sprites(String),
    Icon,
    Film,
    Request(u32),
    Errand(Caller),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default, Serialize, Deserialize)]
pub struct Caller {
    pub worker: u32,
    pub id: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Parcel {
    pub text: String,
    pub parts: Vec<Vec<u8>>,
    pub port: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum SocketOrder {
    Open { url: Url, protocols: Vec<String> },
    Text(String),
    Bytes(Vec<u8>),
    Close { code: Option<u16>, reason: String },
    Taken(usize),
}

#[derive(Debug, Serialize, Deserialize)]
pub enum SocketNews {
    Opened { protocol: String },
    Text(String),
    Bytes(Vec<u8>),
    Sent(usize),
    Closed { code: u16, reason: String, is_clean: bool, has_failed: bool },
}

#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize)]
pub struct KeyPress {
    pub key: String,
    pub code: String,
    pub text: Option<String>,
    pub control: bool,
    pub shift: bool,
    pub alt: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Input {
    Hover(f32, f32),
    Leave,
    Press { x: f32, y: f32, clicks: u32, extend: bool, button: u8 },
    Release { x: f32, y: f32, new_tab: bool },
    Wheel { x: f32, y: f32, dx: f32, dy: f32 },
    ScrollTo(f32, f32),
    Key(KeyPress),
    KeyUp(KeyPress),
    Insert(String),
    Blur,
    SelectAll,
    Copy,
    Cut,
    Choose(NodeId, usize),
    Find(String),
    FindNext(bool),
    Fit(Viewport),
    Freeze,
    ImageLimit(usize),
    Caret(bool),
    Travel { at: usize, url: Url },
    Fullscreen(bool),
}

#[derive(Debug, Serialize, Deserialize)]
pub enum FilmSource {
    Address(Url),
    Bytes(Vec<u8>),
    Stream,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Order {
    Reel(ReelOrder),
    Open(FilmSource),
    Play,
    Pause,
    Seek(f64),
    Rate(f64),
    Repeat(bool),
    Volume(f32),
    Fit { width: u32, height: u32 },
    Close,
}

#[derive(Serialize, Deserialize)]
pub enum FrameSource {
    Address(Request),
    Document(Response),
}

#[derive(Serialize, Deserialize)]
pub enum FrameOrder {
    Open { source: FrameSource, name: String, sandbox: Option<String>, may_fill: bool },
    Adopt { page: u64, name: String, may_fill: bool },
    Fit { width: f32, height: f32, is_shown: bool },
    Close,
    Input(Input),
    Post { data: Parcel, target: String },
}

#[derive(Debug, Serialize, Deserialize)]
pub enum FrameNews {
    Screen { width: usize, height: usize },
    Painted,
    Loaded,
    Overscroll { dx: f32, dy: f32 },
    Fullscreen(bool),
    Post { data: Parcel, origin: String },
}

#[derive(Serialize, Deserialize)]
pub enum Answered {
    Own(Response),
    Pass(Option<Url>),
    Redirect(Url),
    Fail(String),
}

#[derive(Serialize, Deserialize)]
pub enum ServiceOrder {
    Register { url: Url, scope: Option<Url>, is_module: bool },
    Update(Url),
    Drop(Url),
    Post { to: u32, parcel: Parcel },
    Ready { listens: bool },
    Broken(String),
    Done { event: u32, is_good: bool },
    Answer { event: u32, answer: Answered },
    Routes(String),
    Preload { scope: Url, enabled: Option<bool>, value: Option<String> },
    Sync { scope: Url, tag: Option<String> },
    Skip,
    Claim,
    Clients,
    PostClient { to: String, parcel: Parcel },
    Move { client: String, url: Url },
}

#[derive(Serialize, Deserialize)]
pub enum ServiceNews {
    Start { url: Url, is_module: bool },
    Told { kind: String, detail: String, parcel: Parcel },
}

impl ServiceNews {
    pub fn about(kind: &str, detail: String) -> ServiceNews {
        ServiceNews::Told { kind: kind.to_string(), detail, parcel: Parcel::default() }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Framing {
    pub name: String,
    pub base: Url,
    pub may_script: bool,
    pub is_foreign: bool,
    pub may_fill: bool,
    pub depth: u8,
    pub holder: Option<(u64, u32)>,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Probe {
    Run(String),
    Boxes,
}

#[derive(Serialize, Deserialize)]
pub struct Opening {
    pub response: Response,
    pub viewport: Viewport,
    pub scroll: (f32, f32),
    pub visited: Vec<u64>,
    pub image_limit: usize,
    pub stored: Vec<(String, String)>,
    pub session: Vec<(String, String)>,
    pub place: usize,
    pub referrer: String,
    pub framing: Option<Framing>,
    pub service: String,
}

impl Opening {
    pub fn blank(url: Url, service: String) -> Opening {
        Opening {
            response: Response::page(url, "text/html", Vec::new()),
            viewport: Viewport { width: 1.0, height: 1.0, scale: 1.0, dark: false },
            scroll: (0.0, 0.0),
            visited: Vec::new(),
            image_limit: 0,
            stored: Vec::new(),
            session: Vec::new(),
            place: 0,
            referrer: String::new(),
            framing: None,
            service,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub enum ToPage {
    Open { page: u64, opening: Box<Opening> },
    Close { page: u64 },
    Input { page: u64, input: Input },
    Surface { page: u64, width: usize, height: usize },
    Hide { page: u64 },
    Shown { page: u64 },
    Fetched { page: u64, purpose: Purpose, result: Result<Response, String> },
    Answer(Answer),
    Film { page: u64, film: u32, news: News },
    Screen { page: u64, film: u32, width: u32, height: u32 },
    Probe { page: u64, probe: Probe },
    Frame { page: u64, frame: u32, news: FrameNews },
    Post { page: u64, data: Parcel, origin: String },
    Socket { page: u64, caller: Caller, news: SocketNews },
    Data { page: u64, caller: Caller, news: DataNews },
    Compiled { page: u64, caller: Caller, result: Outcome },
    Service { page: u64, id: u32, news: ServiceNews },
}

#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize)]
pub struct Status {
    pub url: Option<Url>,
    pub title: String,
    pub scroll: (f32, f32),
    pub size: (f32, f32),
    pub view: (f32, f32),
    pub pointer: Pointer,
    pub link: Option<Url>,
    pub image: Option<Url>,
    pub hint: Option<String>,
    pub over: Option<u32>,
    pub inside: Option<u32>,
    pub loading: bool,
    pub ready: bool,
    pub progress: f32,
    pub editing: bool,
    pub edited: bool,
    pub selected: bool,
    pub seed: String,
    pub matches: (usize, usize),
    pub memory: usize,
    pub scripts: usize,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Choice {
    pub label: String,
    pub is_selected: bool,
    pub is_barred: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Action {
    Navigate { request: Request, new_tab: bool, replace: bool, up: bool },
    Choose { node: NodeId, area: Rect, options: Vec<Choice> },
    Explain { area: Rect, text: String },
    Address { url: Url, replace: bool },
    Travel(i32),
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Change {
    Set(String, String),
    Remove(String),
    Clear,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FontQuery {
    pub family: String,
    pub weight: f32,
    pub italic: bool,
    pub ch: Option<char>,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Question {
    Font(FontQuery),
    Cookies { page: u64 },
    Fetch { page: u64, request: Request },
    Compile { page: u64, bytes: Vec<u8> },
    Graphics,
}

#[derive(Serialize, Deserialize)]
pub enum Answer {
    Font { found: Option<crate::fontconfig::Match>, size: usize },
    Cookies(String),
    Fetched(Result<Response, String>),
    Compiled(Outcome),
    Graphics,
}

#[derive(Serialize, Deserialize)]
pub enum FromPage {
    Hello,
    Status { page: u64, status: Box<Status> },
    Icon { page: u64, side: u32, pixels: Vec<u8> },
    Painted { page: u64, width: usize, height: usize },
    Act { page: u64, action: Action },
    Fetch { page: u64, purpose: Purpose, request: Request },
    Ask(Question),
    Film { page: u64, film: u32, order: Order },
    Copied { page: u64, text: String },
    Store { page: u64, session: bool, change: Change },
    Cookie { page: u64, text: String },
    Unhandled { page: u64, key: KeyPress },
    Probed { page: u64, text: String },
    Frame { page: u64, frame: u32, order: FrameOrder },
    Overscroll { page: u64, dx: f32, dy: f32 },
    Fullscreen { page: u64, on: bool },
    Post { page: u64, to_top: bool, data: Parcel, target: String },
    Socket { page: u64, caller: Caller, order: SocketOrder },
    Data { page: u64, caller: Caller, order: DataOrder },
    Compile { page: u64, caller: Caller, bytes: Vec<u8> },
    Service { page: u64, id: u32, order: ServiceOrder },
}

impl FromPage {
    pub fn page(&self) -> Option<u64> {
        match self {
            FromPage::Hello | FromPage::Ask(_) => None,
            FromPage::Status { page, .. }
            | FromPage::Icon { page, .. }
            | FromPage::Painted { page, .. }
            | FromPage::Act { page, .. }
            | FromPage::Fetch { page, .. }
            | FromPage::Film { page, .. }
            | FromPage::Copied { page, .. }
            | FromPage::Store { page, .. }
            | FromPage::Cookie { page, .. }
            | FromPage::Unhandled { page, .. }
            | FromPage::Frame { page, .. }
            | FromPage::Overscroll { page, .. }
            | FromPage::Fullscreen { page, .. }
            | FromPage::Post { page, .. }
            | FromPage::Socket { page, .. }
            | FromPage::Data { page, .. }
            | FromPage::Compile { page, .. }
            | FromPage::Service { page, .. }
            | FromPage::Probed { page, .. } => Some(*page),
        }
    }
}
