# Tarn

A small web browser with its own engine, written in Rust. Every tab has a memory limit, and you can always see what each one is using.

There is no Chromium, WebKit or Gecko inside. The page tree, layout, text, painting, networking, image handling and the window itself are written here. A few well-tested parts are reused: Firefox's CSS engine (Stylo), the html5ever parser, taffy for flexbox and grid, QuickJS for scripts and Wasmtime for WebAssembly.

`vendor/` holds changed copies of two of them, plus Wasmtime's code generator:

- QuickJS: functions share their script's source text instead of each keeping a copy, scripts can't detach WebAssembly memory, buffers can grow with it, calls from outside are shorter, waiting on shared memory goes through Tarn, and comparing a large negative BigInt with a number gives the right answer.
- Wasmtime: shared memory counts towards a limit, waiting on it goes through Tarn, so a stopped worker really stops, and an object that a script knows about lives exactly as long as either side needs it. A call can pause while a script finishes something, and a big module can run while the rest of it is still being compiled.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshot-dark.png">
  <img alt="Tarn with three tabs open, showing the memory each one uses" src="docs/screenshot-light.png">
</picture>

## Memory

| Open pages | Tarn | Chrome |
|---|---|---|
| Blank start page | 32 MB | 439 MB |
| Hacker News | 40 MB | 393 MB |
| Wikipedia article | 60 MB | 447 MB |
| The Guardian | 83 MB | 534 MB |
| A GitHub repository | 120 MB | 499 MB |
| BBC News | 155 MB | 536 MB |
| CNN | 181 MB | 1,065 MB |
| Doom, running in WebAssembly | 57 MB | 435 MB |
| Five heavy tabs | 108 MB | 615 MB |

The five tabs are Wikipedia's main page, its United States and Cumbria articles, the Hacker News front page and a thread with about 1,000 comments.

Both browsers had a fresh profile and a 1280×860 window on the same machine (Linux, software rendering, Chrome 148), measured 20 seconds after starting. The numbers are PSS added up over every process. News sites change with their ads and videos, so expect those to move around.

Some of that gap is features: Chrome supports far more of the web. Its script engine is also much faster. Tarn uses QuickJS, which never compiles scripts to machine code. That saves a lot of memory, but pages with heavy scripts load slower. WebAssembly does run as machine code: in small tests its calculations took 1 to 2 times as long as in Chrome, but calls between a script and WebAssembly still take longer: about 5 times as long from WebAssembly to a script and 19 times the other way, which is about 45 billionths of a second per call.

## What works

- Wikipedia with its scripts on, including hover previews
- Hacker News, GitHub, MDN, BBC, The Guardian, CNN, The Verge, npm and others look close to Chrome
- Video and audio (MP4, WebM, MP3, Ogg and more), with controls
- Video that scripts stream in pieces (Media Source Extensions), as hls.js and dash.js do, and fullscreen
- WebGL 1 and 2, on the graphics card or in software
- WebAssembly as real machine code, with SIMD, threads, exceptions and garbage collection. Doom, SQLite, egui, Python (Pyodide with NumPy), FFmpeg and Kotlin apps work. Big apps start while the rest of them is still being compiled
- Service workers with their caches, static routes, navigation preload and background sync, including the ones that switch on shared memory for a site
- WebSockets, web workers, IndexedDB and broadcast channels
- Canvas 2D, web fonts, SVG, animations, transforms, filters and blend modes
- Shadow DOM, custom elements, modules, dialogs, popovers and iframes. Scripts can reach into iframes from their own site
- Tabs, history, address suggestions, find on page, zoom, text selection, forms, downloads
- Follows the system's light or dark setting

Layout is checked against Chrome by comparing the box of every element, with scripts off. On Wikipedia's article about tarns, 14 of 1,475 elements don't line up. "Line up" means within 1 pixel, or 2.5 for inline text, not counting a shift passed down from something higher on the page.

## How the memory limit works

Click the number next to the address bar to see each tab and change the limit (64, 128, 256 or 512 MB).

- A tab hidden for 20 seconds goes to sleep and drops its layout, styles and pictures. It comes back where you left it.
- A tab hidden for 10 minutes, or a sleeping one that is still large, is dropped and loaded again when you return. Tabs with text you typed are left alone.
- A tab at its limit stops loading more pictures.
- Scripts get at most 256 MB per page and 8 seconds per run. WebAssembly gets up to 1 GB on top of that. A page process that ever reaches 2 GB while running WebAssembly is ended.
- Pictures are decoded at the size they are shown, not their full size.

The limit is a target, not a hard wall: a huge page can still go past it.

## Security

Every site runs in its own process, and so does every iframe from another site and every media player. A page that uses WebGL gets one more for its graphics. Those processes can't open files, use the network or start programs. They ask the main process, which checks that a page only gets its own site's cookies and data. The lockdown uses Linux namespaces and a seccomp filter. If the filter can't be installed, the page doesn't open. If your system doesn't allow namespaces, only the filter is used.

Pages can't make machine code either. WebAssembly is compiled in a separate locked-down process that is started for one module and then ends. The page can run the result but not change it. Compiled modules are kept on disk, separately for every site, so the next visit starts faster.

Sites inside an iframe from another site get no cookies or storage, which also stops most cross-site tracking.

This has tests, but nobody outside the project has reviewed it, and it hasn't had the years of attacks other browsers have. Use a mainstream browser for your bank.

## What doesn't work

- Netflix and other sites that need DRM. The software for it is closed and only licensed to approved browsers.
- YouTube's pages load, but it may ask you to sign in to prove you're not a bot before it plays anything
- Shared workers and server-sent events
- Push messages. They only work through a push company's servers, and Tarn doesn't talk to any
- Background sync only runs while the site is open. If you close it first, the sync waits for your next visit
- Service workers inside an iframe from another site
- Windows opened by a script can't talk to the page that opened them
- WebAssembly that calls scripts all the time, or the other way round. Each call costs several times what it does in Chrome
- Container queries, and a few newer CSS features
- Some of WebGL's strict error checks. Pages that rely on an exact error code may behave differently.
- Some sites that check for bots or for a well-known browser
- A page's own Content-Security-Policy isn't enforced, except for who may frame it
- Changing a video's speed also changes its pitch
- No screen reader support
- Only tested on Linux with X11

## Build

```
cargo build --release
./target/release/tarn https://en.wikipedia.org
```

Video and audio need FFmpeg 7 (`libavcodec.so.61`) and PulseAudio or PipeWire's version of it. Everything else works without them.

Run the tests with `cargo test`. To render a page to an image without a window:

```
tarn --shot https://news.ycombinator.com/ page.png --width 1280 --height 900
```

## Keys

| Keys | |
|---|---|
| Ctrl+T, Ctrl+W, Ctrl+Shift+T | New, close, reopen tab |
| Ctrl+1 to Ctrl+9 | Go to a tab |
| Ctrl+L | Address bar |
| Ctrl+F | Find on page |
| Ctrl+H | History |
| Ctrl++, Ctrl+-, Ctrl+0 | Zoom |
| Alt+Left, Alt+Right | Back, forward |

## License

MIT. Stylo is MPL-2.0. QuickJS is MIT. Wasmtime is Apache-2.0 with the LLVM exception.
