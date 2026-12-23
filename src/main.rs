mod bell;
mod boxes;
mod bridge;
mod broker;
mod calls;
mod canvas;
mod cards;
mod codec;
mod compiler;
mod dom;
mod drawing;
mod edit;
mod effects;
mod egl;
mod embeds;
mod films;
mod fontconfig;
mod fonts;
mod forge;
mod frames;
mod fullscreen;
mod glcalls;
mod gpu;
mod host;
mod images;
mod keys;
mod late;
mod layout;
mod legacy;
mod media;
mod memory;
mod messages;
mod natives;
mod net;
mod page;
mod pages;
mod paint;
mod parking;
mod player;
#[cfg(feature = "profile")]
mod profile;
mod raster;
mod records;
mod realms;
mod reels;
mod remote;
mod renderer;
mod sandbox;
mod scene;
mod script;
mod service;
mod services;
mod shaders;
mod shot;
mod sockets;
mod storage;
mod store;
mod streams;
mod style;
mod surface;
mod tape;
mod ui;
mod vault;
mod vectors;
mod wasm;
mod webapi;
mod webgl;
mod wire;
mod workers;

#[global_allocator]
static ALLOCATOR: memory::Counting = memory::Counting;

fn explain(option: &str) -> ! {
    match option {
        "--version" => println!("Tarn {}", env!("CARGO_PKG_VERSION")),
        _ => println!("Usage: tarn [address or search words]..."),
    }

    std::process::exit(!matches!(option, "--version" | "--help") as i32)
}

fn main() {
    memory::configure();
    if std::env::args().nth(1).is_some_and(|argument| argument == "--media") {
        media::run();
    }

    if std::env::args().nth(1).is_some_and(|argument| argument == "--graphics") {
        gpu::run();
    }

    if let Some(option) = std::env::args().nth(1).filter(|argument| argument.starts_with("--") && argument != "--shot") {
        explain(&option);
    }

    style::enable_features();
    let zygote = sandbox::Zygote::start(sandbox::Trades { prepare: renderer::prepare, page: renderer::run, compiler: compiler::run });
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if arguments.first().is_some_and(|argument| argument == "--shot") {
        shot::run(zygote, &arguments[1..]);
        return;
    }

    ui::run(zygote, arguments);
}
