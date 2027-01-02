use super::*;

const VIEWPORT: Viewport = Viewport { width: 1000.0, height: 600.0, scale: 1.0, dark: false };

fn open(html: &str) -> Box<Page> {
    let body = format!("<!doctype html><body style='margin:0'>{html}").into_bytes();
    let url = Url::parse("https://example.com/").unwrap();
    let opening = Opening {
        response: Response::page(url, "text/html; charset=utf-8", body),
        viewport: VIEWPORT,
        scroll: (0.0, 0.0),
        visited: Vec::new(),
        image_limit: usize::MAX,
        stored: Vec::new(),
        session: Vec::new(),
        place: 0,
        referrer: String::new(),
        framing: None,
        service: String::new(),
    };
    let mut page = Page::new(crate::messages::SPARE_IDS, opening, Outbox::default());
    page.update();

    page
}

fn find(page: &Page, id: &str) -> NodeId {
    let has_id = |node: &NodeId| page.dom.element(*node).is_some_and(|element| element.attr("id") == Some(id));

    page.dom.descendants(ROOT).find(has_id).expect("an element with this id")
}

fn rect(page: &Page, id: &str) -> [f32; 4] {
    let layout = page.layout.as_ref().unwrap();
    let rect = layout.page_rect(layout.box_for(find(page, id)).unwrap());

    [rect.x, rect.y, rect.w, rect.h].map(|side| side.round())
}

fn text(page: &Page, id: &str) -> String {
    page.dom.text_content(find(page, id))
}

#[test]
fn margins_collapse_through_empty_blocks() {
    let page = open("<div style='margin-bottom:20px'></div><p id=a style='margin:30px 0;height:10px'></p>");
    assert_eq!(rect(&page, "a"), [0.0, 30.0, 1000.0, 10.0]);
}

#[test]
fn invisible_inline_content_takes_no_space() {
    let page = open("<div><span> </span></div><div id=a style='margin-top:12px;height:10px'></div>");
    assert_eq!(rect(&page, "a"), [0.0, 12.0, 1000.0, 10.0]);
}

#[test]
fn percent_margins_follow_the_container() {
    let page = open(
        "<div style='width:400px'><div style='float:left;width:200px;height:50px'></div>\
         <div id=a style='display:inline-block;width:100px;height:20px;margin:0 12.5%'></div></div>",
    );
    assert_eq!(rect(&page, "a"), [250.0, 0.0, 100.0, 20.0]);
}

#[test]
fn flex_items_measure_inside_their_padding() {
    let page = open(
        "<div style='display:flex;width:300px'><div id=a style='flex:1;padding:0 50px'>\
         <i style='display:inline-block;width:110px;height:40px'></i><i style='display:inline-block;width:110px;height:40px'></i>\
         </div></div>",
    );
    let [_, _, width, height] = rect(&page, "a");
    assert_eq!(width, 300.0);
    assert!(height >= 80.0, "two rows expected, got {height}");
}

#[test]
fn table_columns_share_the_width() {
    let page = open(
        "<table style='width:300px;border-spacing:0'><tr><td style='padding:0;width:100px'>\
         <td id=a style='padding:0;height:20px'></table>",
    );
    assert_eq!(rect(&page, "a"), [100.0, 0.0, 200.0, 20.0]);
}

#[test]
fn scripts_change_the_page() {
    let page = open("<p id=a>before</p><script>document.getElementById('a').textContent = 'after'</script>");
    assert_eq!(text(&page, "a"), "after");
}

#[test]
fn a_script_that_eats_memory_is_stopped() {
    let page = open(
        "<p id=a>before</p><script>const kept = []; while(true) kept.push(new Array(1000).fill(kept.length))</script>\
         <script>document.getElementById('a').textContent = 'still here'</script>",
    );
    assert!(page.heap_bytes() < 270 << 20);
    assert!(!text(&page, "a").is_empty());
}

#[test]
fn a_sleeping_page_wakes_up_the_same() {
    let mut page = open("<style>#a { width: 120px; height: 30px } .tall { height: 50px !important }</style><div id=a></div>");
    let before = rect(&page, "a");
    page.freeze();
    assert!(page.layout.is_none());
    page.update();
    assert_eq!(rect(&page, "a"), before);

    page.freeze();
    page.change_attr(find(&page, "a"), "class", Some("tall"));
    page.update();
    assert_eq!(rect(&page, "a"), [0.0, 0.0, 120.0, 50.0]);
}

fn answer(html: &str, script: &str) -> String {
    let mut page = open(&format!("{html}<p id=answer></p>"));
    page.run_source(&format!("document.getElementById('answer').textContent = String({script})"));

    text(&page, "answer")
}

fn settle(page: &mut Page) {
    let end = Instant::now() + std::time::Duration::from_millis(300);
    while Instant::now() < end {
        page.run_timers();
        while let Some(job) = page.outbox.take() {
            if let crate::broker::Job::Arrived { purpose, result, .. } = job {
                page.fetched(purpose, result);
            }
        }

        page.update();
        if page.next_frame().is_some() {
            page.run_frame();
        }

        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

#[test]
fn every_native_the_scripts_use_exists() {
    let read_all = |folder: &str, ending: &str| -> Vec<String> {
        let files = std::fs::read_dir(folder).unwrap().flatten().map(|entry| entry.path());

        files.filter(|path| path.extension().is_some_and(|kind| kind == ending)).map(|path| std::fs::read_to_string(path).unwrap()).collect()
    };
    let root = env!("CARGO_MANIFEST_DIR");
    let sources = read_all(&format!("{root}/src/js"), "js");
    let known = ["src", "src/wasm"].map(|folder| read_all(&format!("{root}/{folder}"), "rs").concat()).concat();
    for source in sources {
        for part in source.split("native.").skip(1) {
            let name: String = part.chars().take_while(char::is_ascii_alphanumeric).collect();
            if part[name.len()..].starts_with("?.") {
                continue;
            }

            assert!(known.contains(&format!("native, \"{name}\"")) || known.contains(&format!("native.set(\"{name}\"")), "native.{name} is missing");
        }
    }
}

#[test]
fn the_document_can_be_edited() {
    let html = "<ul id=list><li class='a b'>one</li><li>two</li></ul>";
    let cases = [
        ("list.children.length", "2"),
        ("(() => { const items = list.getElementsByTagName('li'); list.append(document.createElement('li')); return items.length })()", "3"),
        ("(() => { list.insertAdjacentHTML('beforeend', '<li>x</li><li>y</li>'); return list.textContent })()", "onetwoxy"),
        ("(() => { const part = document.createDocumentFragment(); part.append('a', document.createElement('b')); list.replaceChildren(part); return list.innerHTML })()", "a<b></b>"),
        ("(() => { list.firstChild.classList.toggle('b'); return list.firstChild.className })()", "a"),
        ("(() => { list.dataset.someName = 1; return list.outerHTML.slice(0, 33) })()", "<ul id=\"list\" data-some-name=\"1\">"),
        ("(() => { list.style.backgroundColor = 'red'; list.style.setProperty('--x', '4px'); return list.getAttribute('style') })()", "background-color: red; --x: 4px;"),
        ("list.querySelector('li + li').previousElementSibling.textContent", "one"),
        ("list.firstChild.compareDocumentPosition(list.lastChild)", "4"),
        ("(() => { list.innerHTML = '<!--mark--><i>z</i>'; return list.firstChild.nodeType + list.firstChild.data })()", "8mark"),
        ("(() => { try { document.querySelector('a:nope(') } catch(error) { return error.name } })()", "SyntaxError"),
        ("(() => { const t = document.createElement('template'); t.innerHTML = '<td>1</td>'; return t.content.firstChild.tagName })()", "TD"),
        ("Object.prototype.toString.call(list) + (list instanceof HTMLUListElement)", "[object HTMLUListElement]true"),
        ("getComputedStyle(list).display + getComputedStyle(list).getPropertyValue('width')", "block960px"),
        ("new DOMParser().parseFromString('<title>t</title><p>x', 'text/html').querySelector('p').textContent", "x"),
        ("(() => { list.innerHTML = '<form name=pay><input type=radio name=sum value=1><input type=radio name=sum value=2 checked><input name=who value=me></form>'; return document.pay.who.value + document.forms.pay.sum.value + document.pay.elements.length })()", "me23"),
        ("document.createElementNS('http://www.w3.org/2000/svg', 'linearGradient').tagName", "linearGradient"),
    ];
    let failures: Vec<_> = cases
        .iter()
        .map(|(script, wanted)| (script, wanted, answer(html, &script.replace("list.", "document.getElementById('list')."))))
        .filter(|(_, wanted, got)| **wanted != got)
        .collect();
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn web_platform_basics_work() {
    let cases = [
        ("new URL('../b?x=1#y', 'https://a.org/c/d/').href", "https://a.org/c/b?x=1#y"),
        ("(() => { const u = new URL('https://a.org/?a=1'); u.searchParams.append('b', 'x y'); return u.href })()", "https://a.org/?a=1&b=x+y"),
        ("btoa('héllo') + atob('aGk=')", "aOlsbG8=hi"),
        ("new TextDecoder().decode(new TextEncoder().encode('žluť')).length", "4"),
        ("JSON.stringify(structuredClone({ a: [1, new Date(0)], m: new Map([[1, 2]]) }))", "{\"a\":[1,\"1970-01-01T00:00:00.000Z\"],\"m\":{}}"),
        ("(1234567.891).toLocaleString()", "1,234,567.891"),
        ("new Intl.NumberFormat('en-US', { style: 'currency', currency: 'USD' }).format(-3.5)", "-$3.50"),
        ("[999999, 12345, 999.9].map((n) => new Intl.NumberFormat('en-US', { notation: 'compact' }).format(n)).join(' ')", "1M 12K 1K"),
        ("new Date(0).toLocaleDateString('en-US', { timeZone: 'UTC', month: 'long', day: 'numeric', year: 'numeric' })", "January 1, 1970"),
        ("matchMedia('(min-width: 500px)').matches", "true"),
        ("CSS.supports('display', 'grid') + '' + CSS.supports('(display: nonsense)')", "truefalse"),
        ("(() => { localStorage.a = 1; localStorage.setItem('b', 2); return Object.keys(localStorage).join() + localStorage.length })()", "a,b2"),
        ("typeof window.onload + window.innerWidth + (window === self)", "object1000true"),
        ("(() => { const c = new AbortController(); c.abort(); return c.signal.aborted + c.signal.reason.name })()", "trueAbortError"),
        ("[...new Headers({ A: '1', b: '2' })].join('|')", "a,1|b,2"),
    ];
    let failures: Vec<_> =
        cases.iter().map(|(script, wanted)| (script, wanted, answer("", script))).filter(|(_, wanted, got)| **wanted != got).collect();
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn events_reach_their_listeners() {
    let mut page = open(
        "<div id=box style='width:100px;height:100px'><button id=go style='width:50px;height:50px'>go</button></div>\
         <input id=check type=checkbox style='position:absolute;left:300px;top:0;margin:0;width:20px;height:20px'><p id=log></p>\
         <script>const log = (text) => { document.getElementById('log').textContent += text + ' '; };\
         box.addEventListener('click', (event) => log('box:' + event.target.id));\
         go.addEventListener('mousedown', () => log('down'));\
         box.addEventListener('mouseenter', () => log('enter'));\
         box.addEventListener('mouseleave', () => log('leave'));\
         check.addEventListener('click', (event) => { log('checked:' + check.checked); event.preventDefault(); });\
         document.addEventListener('keydown', (event) => log(event.key + event.keyCode));</script>"
            .replace("box.", "document.getElementById('box').")
            .replace("go.", "document.getElementById('go').")
            .replace("check.add", "document.getElementById('check').add")
            .replace("check.checked", "event.target.checked")
            .as_str(),
    );
    page.hover(20.0, 20.0);
    page.press(20.0, 20.0, 1, false, 0);
    page.release(20.0, 20.0, false);
    page.hover(310.0, 10.0);
    page.press(310.0, 10.0, 1, false, 0);
    page.release(310.0, 10.0, false);
    page.key(&KeyPress { key: "a".to_string(), code: "KeyA".to_string(), text: Some("a".to_string()), ..KeyPress::default() });
    assert_eq!(text(&page, "log"), "enter down box:go leave checked:true a65 ");
    assert!(!page.is_checked(find(&page, "check")));
}

#[test]
fn timers_frames_and_observers_run() {
    let mut page = open(
        "<p id=log></p><div id=far style='margin-top:3000px;height:10px'></div><script>\
         const log = (text) => { document.getElementById('log').dataset.log = (document.getElementById('log').dataset.log || '') + text; };\
         setTimeout(log, 5, 't');\
         requestAnimationFrame(() => log('f'));\
         Promise.resolve().then(() => log('p'));\
         new MutationObserver((list) => log('m' + list.length)).observe(document.body, { childList: true });\
         document.body.append('x', 'y');\
         new IntersectionObserver((list) => log(list[0].isIntersecting ? 'in' : 'out')).observe(document.getElementById('far'));</script>",
    );
    settle(&mut page);
    let log = |page: &Page| page.dom.element(find(page, "log")).unwrap().attr("data-log").unwrap_or("").to_string();
    let first = log(&page);
    for part in ["t", "f", "p", "m2", "out"] {
        assert!(first.contains(part), "{part} missing in {first}");
    }

    page.scroll_to(0.0, 3000.0);
    settle(&mut page);
    assert!(log(&page).ends_with("in"), "{}", log(&page));
}

#[test]
fn modules_and_script_order_are_respected() {
    let mut page = open(
        "<p id=a></p><script>window.add = (text) => { document.getElementById('a').textContent += text; }</script>\
         <script type=module>import { value } from 'data:text/javascript,export const value = 3'; add('m' + value);</script>\
         <script defer src='data:text/javascript,add(\"d\")'></script>\
         <script src='data:text/javascript,add(\"s\")'></script><script>add('i');\
         const extra = document.createElement('script'); extra.textContent = 'add(\"x\")'; document.body.append(extra); add('j');</script>",
    );
    settle(&mut page);
    assert_eq!(text(&page, "a"), "sixjm3d");
}

#[test]
fn dropped_nodes_are_released() {
    let mut page = open(
        "<div id=a></div><script>window.kept = document.createElement('section'); kept.append(document.createElement('b'));\
         kept.firstChild.mark = 'still here';\
         for(let round = 0; round < 5000; round++) { const node = document.createElement('i'); node.onclick = () => node; node.append('x'); }</script>",
    );
    let before = page.dom.detached_trees().len();
    page.sweep();
    let after = page.dom.detached_trees().len();
    assert!(before > 5000 && after < 5, "{before} trees became {after}");
    page.run_source("document.getElementById('a').textContent = kept.firstChild.mark");
    assert_eq!(text(&page, "a"), "still here");
}

#[test]
fn grid_items_keep_their_stretched_size() {
    let page = open(
        "<div style='width:704px'><div style='display:grid;width:fit-content;min-width:100%'>\
         <div id=grid style='display:grid;height:200px;grid-template:\"a a\" max-content \"b c\" 1fr/minmax(0,1fr) minmax(0,1fr)'>\
         <header id=a style='grid-area:a;display:flex;height:20px'><b>title</b></header>\
         <ul id=b style='grid-area:b;margin:0;padding:0'><li>one</li></ul><div style='grid-area:c'>two</div></div></div></div>",
    );
    assert_eq!(rect(&page, "a"), [0.0, 0.0, 704.0, 20.0]);
    assert_eq!(rect(&page, "b"), [0.0, 20.0, 352.0, 180.0]);
}

#[test]
fn relative_offsets_in_flex_apply_once() {
    let page = open("<div style='display:flex'><i id=a style='position:relative;left:10px;top:6px;width:20px;height:20px'></i></div>");
    assert_eq!(rect(&page, "a"), [10.0, 6.0, 20.0, 20.0]);
}

#[test]
fn percent_heights_follow_a_stretched_parent() {
    let page = open(
        "<div style='display:flex;height:90px'><div style='width:50px'><p id=a style='margin:0;height:50%'></p></div>\
         <div style='width:50px'>text</div></div>",
    );
    assert_eq!(rect(&page, "a"), [0.0, 0.0, 50.0, 45.0]);
}

#[test]
fn tall_buttons_centre_their_content() {
    let page = open("<div style='display:flex;height:100px'><button><b id=a style='display:block;height:20px'>x</b></button></div>");
    assert_eq!(rect(&page, "a")[1], 40.0);
}

#[test]
fn element_loads_stay_off_the_window() {
    let script = "(() => { const seen = []; addEventListener('load', (event) => seen.push(event.target.nodeName), true);\
                  a.dispatchEvent(new Event('load')); window.dispatchEvent(new Event('load')); return seen.join(); })()";
    assert_eq!(answer("<i id=a></i>", script), "#document");
}

#[test]
fn shadow_trees_hide_their_content() {
    let script = "(() => { const host = document.getElementById('host'); const root = host.attachShadow({ mode: 'open' });\
                  root.innerHTML = '<style>b { display: block; width: 30px }</style><b id=in>x</b><slot></slot>';\
                  let seen = ''; document.addEventListener('ping', (event) => { seen = event.target.id; });\
                  root.querySelector('b').dispatchEvent(new CustomEvent('ping', { bubbles: true, composed: true }));\
                  return [document.querySelector('#in'), root.querySelector('b').offsetWidth, seen, host.firstElementChild.assignedSlot !== null].join(); })()";
    assert_eq!(answer("<div id=host><i>y</i></div><b>z</b>", script), ",30,host,true");
}

#[test]
fn sheets_and_dialogs_can_be_scripted() {
    let script = "(() => { const sheet = new CSSStyleSheet(); sheet.replaceSync('#box { width: 44px }'); document.adoptedStyleSheets = [sheet];\
                  const first = box.offsetWidth; sheet.insertRule('#box { height: 12px }', 1); const second = box.offsetHeight;\
                  box.style.setProperty('--gap', '1px'); const old = box.style.removeProperty('--gap');\
                  dialog.showModal(); const shown = dialog.open; dialog.close('done');\
                  return [first, second, old, shown, dialog.open, dialog.returnValue].join(); })()";
    assert_eq!(answer("<div id=box></div><dialog id=dialog>hi</dialog>", script), "44,12,1px,true,false,done");
}

#[test]
fn form_buttons_choose_where_and_how_to_send() {
    let mut page = open(
        "<form action=/save method=post><button id=save></button><button id=drop formaction=/drop></button>\
         <button id=look name=q value=1 formaction=/look formmethod=get></button></form>\
         <dialog id=dialog open><form action=/pay method=post><button id=no value=no formmethod=dialog></button></form></dialog>",
    );
    let mut sent = |id: &str| {
        let button = find(&page, id);
        match page.activate(button, false) {
            Some(Action::Navigate { request, .. }) => format!("{} {}", request.method, request.url.path()),
            _ => "nothing".to_string(),
        }
    };
    assert_eq!(["save", "drop", "look", "no"].map(&mut sent), ["POST /save", "POST /drop", "GET /look", "nothing"]);
    page.run_source("document.getElementById('look').textContent = dialog.open + ' ' + dialog.returnValue");
    assert_eq!(text(&page, "look"), "false no");
}

#[test]
fn forms_sent_by_scripts_keep_what_they_held() {
    let asked = |script: &str| {
        let mut page = open("<form id=form action=/save method=post><input id=note name=note value=first></form><div id=box></div>");
        page.run_source(script);
        let told = page.take_actions().into_iter().map(|action| match action {
            Action::Navigate { request, new_tab, .. } => {
                let body = String::from_utf8(request.body.unwrap_or_default()).unwrap();

                format!("{} {} {body} tab={new_tab}", request.method, request.url)
            }
            _ => "something else".to_string(),
        });

        told.collect::<Vec<_>>().join(", ")
    };
    let saved = |body: &str| format!("POST https://example.com/save {body} tab=false");
    assert_eq!(asked("form.submit()"), saved("note=first"));
    assert_eq!(asked("form.submit(); form.remove()"), saved("note=first"));
    assert_eq!(asked("note.value = 'typed'; form.submit(); form.reset()"), saved("note=typed"));
    assert_eq!(asked("note.value = 'typed'; form.requestSubmit(); form.reset()"), saved("note=typed"));
    assert_eq!(asked("form.submit(); note.value = 'later'"), saved("note=first"));
    assert_eq!(asked("form.submit(); note.disabled = true"), saved("note=first"));
    assert_eq!(
        asked("form.target = '_blank'; form.action = '/print'; form.submit(); form.target = ''; form.action = '/save'"),
        "POST https://example.com/print note=first tab=true"
    );
    let built = "const made = document.createElement('form'); made.method = 'post'; made.action = '/export';\
                 made.innerHTML = '<input type=hidden name=id value=42>'; ";
    let exported = "POST https://example.com/export id=42 tab=false";
    assert_eq!(asked(&format!("{built} document.body.appendChild(made); made.submit(); document.body.removeChild(made)")), exported);
    assert_eq!(asked(&format!("{built} box.append(made); made.submit(); box.innerHTML = ''")), exported);
}

#[test]
fn scripts_can_choose_the_button_that_sends_a_form() {
    let asked = |script: &str| {
        let mut page = open(
            "<form id=form action=/save method=post><input name=q value=2><button id=drop name=act value=delete formaction=/drop></button>\
             <button id=look name=act value=look formaction=/look formmethod=get formtarget=_blank></button><button id=plain></button></form>\
             <button id=far form=form name=act value=far></button>",
        );
        page.run_source(script);
        let told = page.take_actions().into_iter().map(|action| match action {
            Action::Navigate { request, new_tab, .. } => {
                let body = String::from_utf8(request.body.unwrap_or_default()).unwrap();

                format!("{} {} {body} tab={new_tab}", request.method, &request.url[url::Position::BeforePath..])
            }
            _ => "something else".to_string(),
        });

        told.collect::<Vec<_>>().join(", ")
    };
    let cases = [
        ("form.requestSubmit(drop)", "POST /drop q=2&act=delete tab=false"),
        ("form.requestSubmit(look)", "GET /look?q=2&act=look  tab=true"),
        ("form.requestSubmit(far)", "POST /save q=2&act=far tab=false"),
        ("form.requestSubmit(plain)", "POST /save q=2 tab=false"),
        ("form.requestSubmit()", "POST /save q=2 tab=false"),
        ("form.requestSubmit(null)", "POST /save q=2 tab=false"),
        ("form.submit()", "POST /save q=2 tab=false"),
        ("form.requestSubmit(drop); form.remove()", "POST /drop q=2&act=delete tab=false"),
        ("form.onsubmit = (event) => event.submitter.remove(); form.requestSubmit(drop)", "POST /drop q=2 tab=false"),
        ("form.onsubmit = () => false; form.requestSubmit(drop)", ""),
    ];
    let wrong: Vec<_> = cases.into_iter().map(|(script, right)| (script, right, asked(script))).filter(|(_, right, got)| right != got).collect();
    assert!(wrong.is_empty(), "{wrong:#?}");

    let mut page = open("<dialog id=dialog open><form id=pay action=/pay><button id=no value=no formmethod=dialog></button></form></dialog>");
    page.run_source("pay.requestSubmit(no)");
    assert!(page.take_actions().is_empty());
    page.run_source("no.textContent = dialog.open + ' ' + dialog.returnValue");
    assert_eq!(text(&page, "no"), "false no");
}

#[test]
fn lists_of_many_send_every_choice() {
    let list = "<form id=form><select id=list name=s multiple><option id=a selected>a<option selected value=B>b<option>c\
                <option selected disabled>d<optgroup disabled><option selected>e</optgroup></select>\
                <select name=one><option>x<option selected>y</select><button id=send></button></form><p id=told></p>";
    let sent = |page: &mut Page| {
        let button = find(page, "send");
        match page.activate(button, false) {
            Some(Action::Navigate { request, .. }) => request.url.query().unwrap_or("").to_string(),
            _ => "nothing".to_string(),
        }
    };
    let after = |script: &str| {
        let mut page = open(list);
        page.run_source(script);
        sent(&mut page)
    };
    assert_eq!(after(""), "s=a&s=B&one=y");
    assert_eq!(after("list.options[2].selected = true"), "s=a&s=B&s=c&one=y");
    assert_eq!(after("a.selected = false"), "s=B&one=y");
    assert_eq!(after("list.value = 'c'"), "s=c&one=y");
    assert_eq!(after("list.value = 'a'"), "s=a&one=y");
    assert_eq!(after("list.selectedIndex = 1"), "s=B&one=y");
    assert_eq!(after("list.selectedIndex = -1"), "one=y");
    assert_eq!(after("form.replaceWith(form.cloneNode(true))"), "s=a&s=B&one=y");

    let mut page = open(list);
    let node = find(&page, "list");
    page.choose(node, 2);
    page.choose(node, 0);
    assert_eq!(sent(&mut page), "s=B&s=c&one=y");
    page.run_source("told.textContent = [...list.selectedOptions].map((option) => option.value) + ' ' + new FormData(form).getAll('s')");
    assert_eq!(text(&page, "told"), "B,c,d,e B,c");
}

#[test]
fn options_can_have_line_breaks_around_their_text() {
    let list = "<form id=form><select id=list name=s>\n<option>\n  First\n</option>\n<option>\n  Second\n  one\n</option><option>&nbsp;Inner</option></select></form>\
                <p id=told></p>";
    let mut page = open(list);
    let node = find(&page, "list");
    page.choose(node, 1);
    page.run_source("told.textContent = list.selectedIndex + list.value; list.value = 'First'; told.textContent += list.selectedIndex");
    assert_eq!(text(&page, "told"), "1Second one0");
    page.run_source("list.options[1].selected = true");
    assert_eq!(page.form_entries(find(&page, "form"), None), [("s".to_string(), "Second one".to_string())]);
    page.run_source("list.options[2].selected = true; told.textContent = list.selectedIndex");
    assert_eq!(text(&page, "told"), "2");
}

#[test]
fn greyed_out_options_are_never_the_answer() {
    let sent = |options: &str, script: &str| {
        let mut page = open(&format!("<form id=form><select id=list name=s>{options}</select></form><p id=told></p>"));
        if !script.is_empty() {
            page.run_source(script);
        }

        page.run_source("told.textContent = list.selectedIndex + ' ' + list.value");
        let entries = page.form_entries(find(&page, "form"), None);

        format!("{} {:?}", text(&page, "told"), entries.into_iter().map(|entry| entry.1).collect::<Vec<_>>())
    };
    let prompt = "<option disabled selected>Pick one<option>blue<option>red";
    assert_eq!(sent(prompt, ""), "0 Pick one []");
    assert_eq!(sent(&prompt.replace(" selected", ""), ""), "1 blue [\"blue\"]");
    assert_eq!(sent("<optgroup disabled><option>a</optgroup><option>b", ""), "1 b [\"b\"]");
    assert_eq!(sent("<option disabled>a", ""), "-1  []");
    assert_eq!(sent("<option>a<option selected>b<option selected>c", ""), "2 c [\"c\"]");
    assert_eq!(sent(prompt, "list.value = 'red'"), "2 red [\"red\"]");
    assert_eq!(sent(prompt, "list.value = 'red'; list.value = 'Pick one'"), "0 Pick one []");
    assert_eq!(sent(prompt, "list.value = 'nothing like it'"), "-1  []");
    assert_eq!(sent(prompt, "list.selectedIndex = -1"), "-1  []");
    assert_eq!(sent(prompt, "list.selectedIndex = -1; list.add(new Option('green'))"), "1 blue [\"blue\"]");
    assert_eq!(sent(prompt, "list.value = 'red'; list.remove(2)"), "1 blue [\"blue\"]");
    assert_eq!(sent(prompt, "list.value = 'red'; form.reset()"), "0 Pick one []");
    assert_eq!(sent("<option>a<option>b", "list.options[0].disabled = true"), "0 a []");
    assert_eq!(sent("<option disabled>a<option>b", "list.options[0].disabled = false"), "1 b [\"b\"]");

    let mut page = open(&format!("<form id=form><select id=list name=s>{prompt}</select></form>"));
    let (form, list) = (find(&page, "form"), find(&page, "list"));
    page.choose(list, 2);
    page.choose(list, 0);
    assert_eq!(page.form_entries(form, None), [("s".to_string(), "red".to_string())]);
}

#[test]
fn options_with_the_same_value_stay_apart() {
    let mut page = open("<form id=form><select id=list name=s><option value='' disabled selected>Pick one<option value=''>None<option value=1>a<option value=1>b</select></form><p id=told></p>");
    let (form, list) = (find(&page, "form"), find(&page, "list"));
    let mut picked = |index: usize| {
        page.choose(list, index);
        page.run_source("told.textContent = list.selectedIndex");

        (text(&page, "told"), page.form_entries(form, None).into_iter().map(|entry| entry.1).collect::<Vec<_>>())
    };
    assert_eq!(picked(1), ("1".to_string(), vec![String::new()]));
    assert_eq!(picked(3), ("3".to_string(), vec!["1".to_string()]));
    page.run_source("list.options[2].selected = true; told.textContent = list.selectedIndex; list.selectedIndex = 3; told.textContent += list.selectedIndex");
    assert_eq!(text(&page, "told"), "23");
}

#[test]
fn forms_go_back_to_how_they_started() {
    let form = "<form id=form><input id=typed name=t value=old><textarea id=long name=l>first</textarea>\
                <input id=box type=checkbox name=b checked><input type=radio name=r value=1 checked><input id=two type=radio name=r value=2>\
                <select id=one name=o><option>x<option selected>y<option>z</select>\
                <select id=many name=m multiple><option selected>a<option>b</select>\
                <button id=clear type=reset></button><input id=wipe type=reset><button id=off type=reset disabled></button></form>\
                <input id=outer name=e form=form><input id=token type=hidden name=h form=form value=1><p id=told></p>";
    let fill = "typed.value = 'new'; long.value = 'second'; box.checked = false; two.checked = true; one.value = 'z';\
                many.options[0].selected = false; many.options[1].selected = true; outer.value = 'more'; token.value = 'kept';";
    let sent = |page: &Page| {
        let entries = page.form_entries(find(page, "form"), None);

        entries.into_iter().map(|(name, value)| name + "=" + &value).collect::<Vec<_>>().join("&")
    };
    let (start, filled) = ("t=old&l=first&b=on&r=1&o=y&m=a&e=&h=kept", "t=new&l=second&r=2&o=z&m=b&e=more&h=kept");

    let mut page = open(form);
    page.run_source(fill);
    assert_eq!(sent(&page), filled);
    page.run_source("form.reset()");
    assert_eq!(sent(&page), start);

    for (button, wanted) in [("clear", start), ("wipe", start), ("off", filled)] {
        let mut page = open(form);
        page.run_source(fill);
        let button = find(&page, button);
        assert!(page.activate(button, false).is_none());
        assert_eq!(sent(&page), wanted);
    }

    let mut page = open(form);
    page.run_source(&format!("{fill} form.onreset = (event) => {{ told.textContent += event.type; event.preventDefault(); }}; form.reset()"));
    let button = find(&page, "clear");
    page.activate(button, false);
    assert_eq!(sent(&page), filled);
    assert_eq!(text(&page, "told"), "resetreset");

    page.run_source("const copy = form.cloneNode(true); copy.reset(); told.textContent = one.value + copy.querySelector('select').value");
    assert_eq!(text(&page, "told"), "zy");
}

#[test]
fn greyed_out_controls_ignore_clicks() {
    let told = |markup: &str, script: &str, tap: bool| {
        let place = "style='position:absolute;left:0;top:0;width:100px;height:40px;margin:0'";
        let watch = "for(const kind of ['mousedown', 'mouseup', 'click', 'dblclick']) { addEventListener(kind, () => { told.textContent += kind + ' '; }); }";
        let mut page = open(&format!("<div>{}</div><p id=told></p><script>{watch}</script>", markup.replace("AT", place)));
        page.run_source(script);
        if tap {
            page.press(50.0, 20.0, 2, false, 0);
            page.release(50.0, 20.0, false);
        }

        text(&page, "told")
    };

    let off = [
        "<button AT disabled>Pay</button>",
        "<button AT disabled><b style='display:block;height:40px'>Pay</b></button>",
        "<input AT type=submit disabled>",
        "<input AT type=checkbox disabled>",
        "<input AT disabled>",
        "<select AT disabled><option>x</select>",
        "<a href=/away><button AT disabled>Pay</button></a>",
    ];
    for markup in off {
        assert_eq!(told(markup, "", true), "", "{markup}");
        assert!(told(&markup.replace(" disabled", ""), "", true).starts_with("mousedown mouseup click "), "{markup}");
    }

    let pay = "<button AT id=pay onclick='this.disabled = true'>Pay</button>";
    assert_eq!(told(pay, "pay.click(); pay.click()", false), "click ");
    assert_eq!(told(pay, "pay.click()", true), "click ");
    assert_eq!(told(pay, "pay.disabled = true; pay.disabled = false", true), "mousedown mouseup click ");
    assert_eq!(told(pay, "pay.disabled = true; pay.dispatchEvent(new Event('click', { bubbles: true }))", false), "click ");
    let label = "<label AT for=pay>Pay now</label><button id=pay disabled>Pay</button>";
    assert_eq!(told(label, "", true), "mousedown mouseup click dblclick ");
    assert_eq!(told(&label.replace(" disabled", ""), "", true), "mousedown mouseup click click dblclick ");

    let mut page = open("<button id=pay onclick='told.textContent += 1; this.disabled = true'>Pay</button><p id=told></p>");
    page.run_source("pay.focus()");
    for _ in 0..2 {
        page.key(&KeyPress { key: "Enter".into(), ..Default::default() });
    }
    assert_eq!(text(&page, "told"), "1");
}

#[test]
fn greyed_out_sections_are_off_as_a_whole() {
    let sent = |markup: &str, script: &str| {
        let mut page = open(&format!("<form id=form>{markup}</form><form id=other></form><button id=send form=form></button>"));
        page.run_source(script);
        let button = find(&page, "send");
        match page.activate(button, false) {
            Some(Action::Navigate { request, .. }) => request.url.query().unwrap_or("").to_string(),
            _ => "nothing".to_string(),
        }
    };

    let card = "<fieldset id=set disabled><p><input id=a name=a value=1></p></fieldset><input id=b name=b value=2>";
    let same = [
        ("", "b=2"),
        ("set.disabled = false", "a=1&b=2"),
        ("set.disabled = false; set.disabled = true", "b=2"),
        ("set.append(b)", ""),
        ("form.append(a)", "b=2&a=1"),
        ("set.before(...set.childNodes)", "a=1&b=2"),
        ("set.innerHTML = '<input name=c value=3>'", "b=2"),
        ("set.insertAdjacentHTML('afterbegin', '<legend><input name=c value=3></legend>')", "c=3&b=2"),
        ("const top = document.createElement('legend'); top.append(a); set.append(top)", "a=1&b=2"),
        ("const copy = set.cloneNode(true); set.remove(); form.append(copy)", "b=2"),
        ("a.disabled = true; a.disabled = false", "b=2"),
        ("a.disabled = true; set.disabled = false", "b=2"),
    ];
    for (script, wanted) in same {
        assert_eq!(sent(card, script), wanted, "{script}");
    }

    let legends = "<fieldset id=set disabled><legend id=first><input name=a value=1><fieldset><input name=b value=2></fieldset></legend>\
                   <legend><input name=c value=3></legend><div><legend><input name=d value=4></legend></div></fieldset>";
    assert_eq!(sent(legends, ""), "a=1&b=2");
    assert_eq!(sent(legends, "first.remove()"), "c=3");
    assert_eq!(sent(&format!("<fieldset disabled>{legends}</fieldset>"), ""), "");
    let kinds = "<fieldset disabled><textarea name=a>1</textarea><select name=b><option>2</select><input type=checkbox name=c checked></fieldset>";
    assert_eq!(sent(kinds, ""), "");
    assert_eq!(sent(&kinds.replace(" disabled", ""), ""), "a=1&b=2&c=on");

    let told = |markup: &str, script: &str, tap: bool| {
        let place = "style='position:absolute;left:0;top:0;width:100px;height:40px;margin:0'";
        let mut page = open(&format!("{}<p id=told></p><script>addEventListener('click', () => {{ told.textContent += 'click '; }})</script>", markup.replace("AT", place)));
        page.run_source(script);
        page.update();
        if tap {
            page.press(50.0, 20.0, 1, false, 0);
            page.release(50.0, 20.0, false);
        }

        text(&page, "told")
    };
    let pay = "<fieldset id=set disabled><button AT id=pay>Pay</button></fieldset>";
    assert_eq!(told(pay, "pay.click()", true), "");
    assert_eq!(told(pay, "set.disabled = false; pay.click()", true), "click click ");
    assert_eq!(told("<fieldset id=set><button AT id=pay onclick='set.disabled = true'>Pay</button></fieldset>", "pay.click(); pay.click()", true), "click ");
    assert_eq!(told("<fieldset disabled><legend><button AT id=pay>Pay</button></legend></fieldset>", "", true), "click ");
    assert_eq!(told("<fieldset disabled><input AT type=checkbox id=box></fieldset>", "box.click(); told.textContent = box.checked + ' '", true), "false ");

    let look = "told.textContent = [getComputedStyle(pay).color, pay.matches(':disabled'), pay.matches(':enabled'), pay.disabled]";
    assert_eq!(told(pay, look, false), "rgb(128, 128, 128),true,false,false");
    let back = told(pay, &format!("getComputedStyle(pay).color; set.disabled = false; {look}"), false);
    assert!(back.ends_with(",false,true,false") && !back.starts_with("rgb(128"), "{back}");
    let shut = told(&pay.replace(" disabled", ""), &format!("getComputedStyle(pay).color; set.disabled = true; {look}"), false);
    assert_eq!(shut, "rgb(128, 128, 128),true,false,false");

    let mut page = open("<fieldset disabled><legend><input id=a></legend><input id=b style='position:absolute;left:0;top:200px;width:100px;height:40px;margin:0'></fieldset><p id=told></p>");
    page.press(50.0, 220.0, 1, false, 0);
    page.release(50.0, 220.0, false);
    page.insert_text("x");
    page.run_source("a.focus(); b.focus(); told.textContent = b.value + document.activeElement.id");
    assert_eq!(text(&page, "told"), "a");
}

#[test]
fn forms_wait_for_the_answers_they_need() {
    let sent = |page: &mut Page, id: &str| {
        let button = find(page, id);
        let action = page.activate(button, false);
        let notes = page.take_actions().into_iter().filter_map(|action| match action {
            Action::Explain { text, area } => Some(format!("{text} {}", area.y)),
            _ => None,
        });
        let notes = notes.collect::<Vec<_>>().join(", ");
        match action {
            Some(Action::Navigate { request, .. }) => format!("sent {}{notes}", request.url.query().unwrap_or("")),
            _ => notes,
        }
    };
    let field = |markup: &str, script: &str| {
        let mut page = open(&format!("<form id=form>{markup}<button id=send></button></form>"));
        if !script.is_empty() {
            page.run_source(script);
        }

        sent(&mut page, "send")
    };

    let name = "<input id=a name=a required style='position:absolute;top:50px'>";
    assert_eq!(field(name, ""), "Please fill in this field. 50");
    assert_eq!(field(name, "a.value = 'x'"), "sent a=x");
    assert_eq!(field(&format!("{name}<input id=b name=b required>"), "a.value = 'x'; b.style.display = 'none'"), "");
    assert_eq!(field(&name.replace("50px", "3000px;height:30px;box-sizing:border-box"), ""), "Please fill in this field. 570");

    let waits = [
        "<textarea name=a required></textarea>",
        "<input type=checkbox name=a required>",
        "<input type=radio name=a><input type=radio name=a required>",
        "<select name=a required><option value=''>Pick one<option>x</select>",
        "<select name=a required multiple><option>x</select>",
        "<select name=a required></select>",
        "<input type=email name=a value=nobody>",
        "<input type=url name=a value=example.com>",
        "<input name=a pattern='[0-9]{3}' value=12>",
        "<fieldset disabled><legend><input name=a required></legend></fieldset>",
    ];
    for markup in waits {
        let told = field(markup, "");
        assert!(told.starts_with("Please "), "{markup}: {told}");
    }

    let goes = [
        "<input required disabled>",
        "<input required readonly>",
        "<fieldset disabled><legend></legend><input required></fieldset>",
        "<input type=hidden required>",
        "<input type=range required>",
        "<input type=file required>",
        "<input type=radio name=a required><input type=radio name=a checked>",
        "<select required><option>x</select>",
        "<select required><option>x<option value='' selected>none</select>",
        "<input type=email value=' me@example.com '>",
        "<input type=email multiple value='a@example.com, b@example.com'>",
        "<input pattern='[0-9]{3}'>",
        "<input pattern='[' value=12>",
    ];
    for markup in goes {
        let told = field(markup, "");
        assert!(told.starts_with("sent "), "{markup}: {told}");
    }

    let form = "<form id=form><input id=a name=a required><button id=send></button><button id=skip formnovalidate></button></form><p id=told></p>";
    let mut page = open(form);
    assert_eq!(sent(&mut page, "skip"), "sent a=");
    page.run_source(
        "form.onsubmit = () => { told.textContent += 'submit '; };\
         a.oninvalid = (event) => { told.textContent += 'invalid '; event.preventDefault(); }; form.requestSubmit(); form.requestSubmit(skip)",
    );
    assert_eq!(text(&page, "told"), "invalid submit ");
    assert_eq!(sent(&mut page, "send"), "");
    assert_eq!(text(&page, "told"), "invalid submit invalid ");
    page.run_source("form.noValidate = true");
    assert_eq!(sent(&mut page, "send"), "sent a=");

    let mut page = open(form);
    page.run_source("a.value = 'x'; a.setCustomValidity('Taken')");
    assert!(sent(&mut page, "send").starts_with("Taken "));
    page.run_source("a.setCustomValidity('')");
    assert_eq!(sent(&mut page, "send"), "sent a=x");
    page.run_source("a.value = ''");
    page.take_actions();
    let input = find(&page, "a");
    page.set_focus(Some(input));
    assert!(page.enter().is_none());
}

#[test]
fn pages_reload_themselves() {
    let asked = |script: &str| {
        let mut page = open("<p id=part>");
        page.run_source(script);
        let told = page.take_actions().into_iter().map(|action| match action {
            Action::Navigate { request, replace, .. } => format!("{} fresh={} replace={replace}", request.url, request.refresh),
            Action::Address { url, .. } => format!("moved to {url}"),
            _ => "something else".to_string(),
        });

        told.collect::<Vec<_>>().join(", ")
    };
    let again = "https://example.com/#part fresh=true replace=true";
    assert_eq!(asked("location.reload()"), "https://example.com/ fresh=true replace=true");
    assert_eq!(asked("location.hash = 'part'; location.reload()"), format!("moved to https://example.com/#part, {again}"));
    assert_eq!(asked("history.replaceState(null, '', '#part'); location.reload()"), format!("moved to https://example.com/#part, {again}"));
    assert_eq!(asked("history.replaceState(null, '', '#part'); history.go(0)"), format!("moved to https://example.com/#part, {again}"));
    assert_eq!(asked("location.href = '#part'"), "moved to https://example.com/#part");
    assert_eq!(asked("location.href = '/next'"), "https://example.com/next fresh=false replace=false");
}

#[test]
fn canvases_remember_what_was_drawn() {
    let script = "(() => { const pen = canvas.getContext('2d'); pen.fillStyle = '#f00'; pen.fillRect(2, 2, 4, 4); pen.clearRect(4, 4, 1, 1);\
                  pen.save(); pen.translate(10, 0); pen.fillStyle = 'rgba(0, 0, 255, 1)'; pen.fillRect(0, 0, 2, 2); pen.restore();\
                  const at = (x, y) => [...pen.getImageData(x, y, 1, 1).data].join(' ');\
                  return [at(3, 3), at(4, 4), at(10, 1), at(0, 0)].join(); })()";
    assert_eq!(answer("<canvas id=canvas width=20 height=10></canvas>", script), "255 0 0 255,0 0 0 0,0 0 255 255,0 0 0 0");
}

#[test]
fn emoji_have_a_size_on_canvases() {
    let script = "(() => {
        const pen = document.createElement('canvas').getContext('2d');
        pen.font = '40px sans-serif';
        const box = pen.measureText('\u{1f427}');

        return box.width === 0 || box.actualBoundingBoxRight - -box.actualBoundingBoxLeft > 20;
    })()";
    assert_eq!(answer("", script), "true");
}

const CALCULATOR: &str = r#"(module
    (import "env" "ask" (func $ask (param i32) (result i32)))
    (memory (export "memory") 1 4)
    (table (export "table") 2 funcref)
    (type $pick (func (param i32) (result i32)))
    (global (export "count") (mut i32) (i32.const 5))
    (func (export "add") (param i32 i32) (result i32) local.get 0 local.get 1 i32.add)
    (func (export "divide") (param i32 i32) (result i32) local.get 0 local.get 1 i32.div_s)
    (func (export "long") (param i64) (result i64) local.get 0 i64.const 1 i64.add)
    (func (export "pair") (result i32 f64) i32.const 1 f64.const 2.5)
    (func (export "ask") (param i32) (result i32) local.get 0 call $ask)
    (func (export "pick") (param i32 i32) (result i32) local.get 1 local.get 0 call_indirect (type $pick))
    (func (export "grow") (result i32) i32.const 1 memory.grow)
    (func (export "echo") (param externref) (result externref) local.get 0)
    (func $deep (export "deep") (param i32) (result i32) local.get 0 call $deep)
    (func (export "lanes") (result i32) v128.const i32x4 1 2 3 4 v128.const i32x4 5 6 7 8 i32x4.add i32x4.extract_lane 3)
)"#;

fn calculate(script: &str) -> String {
    let bytes = wat::parse_str(CALCULATOR).unwrap();

    answer(
        "",
        &format!(
            "(() => {{
                const module = new WebAssembly.Module(new Uint8Array({bytes:?}));
                const start = (ask) => new WebAssembly.Instance(module, {{ env: {{ ask }} }}).exports;
                const failure = (run) => {{ try {{ return run(); }} catch(e) {{ return e.name; }} }};
                const it = start((x) => x * 2);

                {script}
            }})()"
        ),
    )
}

#[test]
fn compiled_modules_calculate() {
    assert_eq!(calculate("return [it.add(2, 3), it.long(2n ** 53n), it.pair(), it.ask(21), it.lanes()]"), "5,9007199254740993,1,2.5,42,12");
    assert_eq!(calculate("it.count.value += 2; return it.count.value"), "7");
    assert_eq!(calculate("const o = {}; return [it.echo(o) === o, it.echo(null) === null, it.echo('x')]"), "true,true,x");
}

#[test]
fn compiled_modules_fail_like_scripts() {
    let script = "const own = new RangeError('mine');
        const bad = start(() => { throw own; });
        const caught = (() => { try { bad.ask(1); } catch(e) { return e === own; } })();

        return [failure(() => it.divide(1, 0)), failure(() => it.deep(1)), caught, failure(() => it.long(1)),
            failure(() => new WebAssembly.Module(new Uint8Array([1]))), failure(() => new WebAssembly.Instance(module, { env: {} })),
            failure(() => it.pick(0, 1)), it.add(1, 1)]";
    assert_eq!(calculate(script), "RuntimeError,RangeError,true,TypeError,CompileError,LinkError,RuntimeError,2");
}

#[test]
fn compiled_memory_is_shared_with_scripts() {
    let script = "const old = it.memory.buffer;
        new Uint8Array(old)[9] = 7;
        it.grow();
        const now = it.memory.buffer;

        return [old.byteLength, now.byteLength, new Uint8Array(now)[9], failure(() => now.transfer()), failure(() => it.memory.grow(9))]";
    assert_eq!(calculate(script), "0,131072,7,TypeError,RangeError");
}

#[test]
fn compiled_modules_call_each_other() {
    let script = "const other = start((x) => it.add(x, 100));
        it.table.set(1, other.ask);
        const nested = start((x) => x > 0 ? nested.ask(x - 1) + 1 : 0);

        return [it.pick(1, 5), it.table.get(1) === other.ask, nested.ask(50)]";
    assert_eq!(calculate(script), "105,true,50");
}

#[test]
fn compiled_memory_is_given_back() {
    let bytes = wat::parse_str(CALCULATOR).unwrap();
    let page = open(&format!(
        "<p id=a></p><script>
            for(let round = 0; round < 60; round++) {{
                new Uint8Array(new WebAssembly.Memory({{ initial: 512 }}).buffer)[0] = 1;
                new WebAssembly.Instance(new WebAssembly.Module(new Uint8Array({bytes:?})), {{ env: {{ ask() {{}} }} }});
            }}

            document.getElementById('a').textContent = 'done';
        </script>"
    ));
    assert_eq!(text(&page, "a"), "done");
    assert!(page.reserved_bytes() <= 512 << 20);
    assert!(page.memory() < 64 << 20);
}

fn run_module(source: &str, imports: &str, script: &str) -> String {
    let bytes = wat::parse_str(source).unwrap();

    answer(
        "",
        &format!(
            "(() => {{
                const module = new WebAssembly.Module(new Uint8Array({bytes:?}), {{ builtins: ['js-string'], importedStringConstants: 'texts' }});
                const it = new WebAssembly.Instance(module, {imports}).exports;
                const failure = (run) => {{ try {{ return run(); }} catch(e) {{ return e; }} }};

                {script}
            }})()"
        ),
    )
}

const OLD_THROWER: &str = r#"(module
    (import "env" "ask" (func $ask (param i32) (result i32)))
    (tag $one (export "one") (param i32))
    (tag $two (param i32 i64))
    (func $throw (param i32)
        (if (i32.eq (local.get 0) (i32.const 1)) (then (throw $one (i32.const 11))))
        (if (i32.eq (local.get 0) (i32.const 2)) (then (throw $two (i32.const 20) (i64.const 2))))
        (if (i32.eq (local.get 0) (i32.const 3)) (then (drop (call $ask (i32.const 3))))))
    (func (export "plain") (param i32) (result i32)
        try (result i32)
            local.get 0 call $throw i32.const 0
        catch $one
        catch $two
            i32.wrap_i64 i32.add
        catch_all
            i32.const 99
        end)
    (func (export "again") (param i32) (result i32)
        try (result i32)
            try (result i32)
                local.get 0 call $throw i32.const 0
            catch $one
                drop rethrow 0
            catch_all
                rethrow 0
            end
        catch $one
            i32.const 100 i32.add
        catch_all
            i32.const 7
        end)
    (func (export "passed") (param i32) (result i32)
        try (result i32)
            try (result i32)
                try (result i32)
                    local.get 0 call $throw i32.const 0
                delegate 1
            catch_all
                i32.const -1
            end
        catch $one
            i32.const 200 i32.add
        catch_all
            i32.const 8
        end)
    (func (export "nested") (param i32) (result i32)
        (local i32)
        try
            local.get 0 call $throw
        catch $one
            local.set 1
            try
                i32.const 2 call $throw
            catch $two
                drop local.get 1 i32.add local.set 1
            end
        end
        local.get 1)
    (func (export "loose") (param i32)
        try
            local.get 0 call $throw
        catch $two
            drop drop
        end))"#;

#[test]
fn older_exceptions_are_caught() {
    let imports = "{ env: { ask() { throw new RangeError('mine'); } } }";
    let script = "const all = (run) => [0, 1, 2, 3].map(run).join(' ');
        const loose = failure(() => it.loose(1));

        return [all(it.plain), all(it.again), all(it.passed), it.nested(1), it.loose(2) === undefined,
            loose instanceof WebAssembly.Exception, loose.is(it.one), loose.getArg(it.one, 0), failure(() => it.loose(3)).message]";
    assert_eq!(run_module(OLD_THROWER, imports, script), "0 11 22 99,0 111 7 7,0 211 8 8,31,true,true,true,11,mine");
}

#[test]
fn exceptions_cross_into_scripts() {
    let source = r#"(module
        (import "env" "tag" (tag $tag (param i32 externref)))
        (import "env" "script" (tag $script (param externref)))
        (import "env" "ask" (func $ask))
        (func (export "throw") (throw $tag (i32.const 4) (ref.null extern)))
        (func (export "catch") (result i32 externref)
            (block $caught (result i32 externref)
                (try_table (catch $tag $caught) (call $ask))
                (i32.const 0) (ref.null extern)))
        (func (export "value") (result externref)
            (block $caught (result externref)
                (try_table (catch $script $caught) (call $ask))
                (ref.null extern))))"#;
    let imports = "(globalThis.own = { thrown: null }, globalThis.tag = new WebAssembly.Tag({ parameters: ['i32', 'externref'] }),
        { env: { tag, script: WebAssembly.JSTag, ask() { throw own.thrown; } } })";
    let script = "const object = { a: 1 };
        own.thrown = new WebAssembly.Exception(tag, [5, object]);
        const [number, same] = it.catch();
        own.thrown = object;
        const caught = failure(() => it.throw());

        return [number, same === object, it.value() === object, failure(() => it.catch()) === object, caught.is(tag), caught.getArg(tag, 0),
            failure(() => new WebAssembly.Exception(tag, [1])).name, failure(() => new WebAssembly.Tag({})).name]";
    assert_eq!(run_module(source, imports, script), "5,true,true,true,true,4,TypeError,TypeError");
}

#[test]
fn collected_objects_keep_their_identity() {
    let source = r#"(module
        (type $pair (struct (field i32) (field (mut (ref null $pair)))))
        (type $row (array (mut i32)))
        (func (export "make") (param i32 (ref null $pair)) (result (ref $pair)) (struct.new $pair (local.get 0) (local.get 1)))
        (func (export "sum") (param (ref null $pair)) (result i32)
            (local $sum i32)
            (block $done (loop $next
                (br_if $done (ref.is_null (local.get 0)))
                (local.set $sum (i32.add (local.get $sum) (struct.get $pair 0 (local.get 0))))
                (local.set 0 (struct.get $pair 1 (local.get 0)))
                (br $next)))
            (local.get $sum))
        (func (export "next") (param (ref $pair)) (result (ref null $pair)) (struct.get $pair 1 (local.get 0)))
        (func (export "waste") (param i32) (loop $again
            (drop (array.new_default $row (i32.const 1000)))
            (br_if $again (local.tee 0 (i32.sub (local.get 0) (i32.const 1))))))
        (func (export "echo") (param anyref) (result anyref) (local.get 0))
        (func (export "wrap") (param externref) (result anyref) (any.convert_extern (local.get 0))))"#;
    let script = "const first = it.make(1, null);
        const second = it.make(2, first);
        it.waste(60000);
        const object = {};

        return [it.next(second) === first, it.sum(second), it.echo(first) === first, it.echo(5), it.echo(object) === object, it.wrap(first) === first,
            typeof first, Object.isFrozen(first), Object.getPrototypeOf(first), failure(() => it.sum({})).name, failure(() => it.next(null)).name,
            [...Array(5000).keys()].map((n) => it.echo({ n })).every(({ n }, at) => n === at)]";
    assert_eq!(run_module(source, "{}", script), "true,3,true,5,true,true,object,true,,TypeError,TypeError,true");
}

#[test]
fn compiled_modules_use_strings() {
    let source = r#"(module
        (type $units (array (mut i16)))
        (import "texts" "hello" (global $hello externref))
        (import "wasm:js-string" "length" (func $length (param externref) (result i32)))
        (import "wasm:js-string" "concat" (func $concat (param externref externref) (result (ref extern))))
        (import "wasm:js-string" "intoCharCodeArray" (func $into (param externref (ref null $units) i32) (result i32)))
        (import "wasm:js-string" "fromCharCodeArray" (func $from (param (ref null $units) i32 i32) (result (ref extern))))
        (func (export "greet") (param externref) (result externref) (call $concat (global.get $hello) (local.get 0)))
        (func (export "size") (param externref) (result i32) (call $length (local.get 0)))
        (func (export "middle") (param externref) (result externref)
            (local $units (ref null $units))
            (local.set $units (array.new_default $units (i32.const 10)))
            (drop (call $into (local.get 0) (local.get $units) (i32.const 1)))
            (call $from (local.get $units) (i32.const 2) (i32.const 4))))"#;
    let script = "return [it.greet(' you'), it.size('four'), it.middle('abcd'), WebAssembly.Module.imports(module).length, failure(() => it.size(1)).name]";
    assert_eq!(run_module(source, "{}", script), "hello you,4,bc,0,RuntimeError");
}

#[test]
fn long_memories_count_in_bigints() {
    let script = "const memory = new WebAssembly.Memory({ initial: 1n, maximum: 3n, address: 'i64' });
        const table = new WebAssembly.Table({ element: 'externref', initial: 2n, address: 'i64' });
        table.set(1n, 'x');

        return [memory.grow(1n), memory.buffer.byteLength, table.length, table.get(1n), failure(() => memory.grow(1)).name]";
    assert_eq!(run_module("(module)", "{}", script), "1,131072,2,x,TypeError");
}

#[test]
fn shared_memory_needs_an_isolated_page() {
    let script = "const memory = new WebAssembly.Memory({ initial: 1, maximum: 2, shared: true });
        const buffer = memory.buffer;
        memory.grow(1);

        return [typeof SharedArrayBuffer, crossOriginIsolated, buffer.byteLength, memory.buffer.byteLength, Object.isFrozen(buffer),
            failure(() => structuredClone(memory)).name, failure(() => new WebAssembly.Memory({ initial: 1, shared: true })).name,
            failure(() => Atomics.wait(new Int32Array(buffer), 0, 0)).name]";
    assert_eq!(run_module("(module)", "{}", script), "undefined,false,65536,131072,true,DataCloneError,TypeError,TypeError");
}

#[test]
fn long_numbers_compare_with_plain_ones() {
    let script = "[-22n, 22n, -(2n ** 60n)].map((big) => [big < -(2 ** 53), big > 2 ** 53, big < -21, big > -(2 ** 70)].map(Number).join('')).join()";
    assert_eq!(answer("", script), "0011,0001,1011");
}

#[test]
fn canvases_take_whole_pictures() {
    let script = "(() => { const sheet = new OffscreenCanvas(4, 3); sheet.getContext('2d').fillRect(0, 0, 4, 3); \
        const target = document.createElement('canvas'); const frames = target.getContext('bitmaprenderer'); \
        const picture = sheet.transferToImageBitmap(); frames.transferFromImageBitmap(picture); \
        const alpha = target.getContext('2d').getImageData(3, 2, 1, 1).data[3]; \
        return [target.width, target.height, alpha, picture.width, frames.canvas === target].join(); })()";
    assert_eq!(answer("", script), "4,3,255,0,true");
}

#[test]
fn handles_live_as_long_as_their_objects() {
    let source = "(module (type $box (struct (field (mut i32))))
        (global $kept (mut (ref null $box)) (ref.null $box))
        (func (export \"make\") (param i32) (result anyref) (struct.new $box (local.get 0)))
        (func (export \"keep\") (param anyref) (global.set $kept (ref.cast (ref null $box) (local.get 0))))
        (func (export \"kept\") (result anyref) (global.get $kept))
        (func (export \"value\") (param anyref) (result i32) (struct.get $box 0 (ref.cast (ref $box) (local.get 0))))
        (func (export \"churn\") (param i32) (loop $more
            (drop (struct.new $box (local.get 0)))
            (br_if $more (local.tee 0 (i32.sub (local.get 0) (i32.const 1)))))))";
    let script = "const x = it; const names = new WeakMap(); \
        const kept = (() => { const made = x.make(7); x.keep(made); names.set(made, 'seven'); return new WeakRef(made); })(); \
        const lost = (() => new WeakRef(x.make(8)))(); const held = x.make(9); \
        for(let k = 0; k < 4; k++) { x.churn(2000000); x.value(held); } \
        const again = kept.deref(); \
        const first = [again === x.kept(), names.get(again), again && x.value(again), lost.deref(), x.value(held)]; \
        x.keep(null); return first.join();";
    assert_eq!(run_module(source, "{}", script), "true,seven,7,,9");
}

fn run_paused(source: &str, imports: &str, script: &str) -> String {
    let bytes = wat::parse_str(source).unwrap();
    let mut page = open(&format!(
        "<p id=a></p><script>(async () => {{
            const wait = (value) => new Promise((resolve) => setTimeout(() => resolve(value), 1));
            const failure = async (run) => {{ try {{ return await run(); }} catch(e) {{ return e.name || e; }} }};
            const later = (run) => new WebAssembly.Suspending(run);
            const module = new WebAssembly.Module(new Uint8Array({bytes:?}));
            const it = new WebAssembly.Instance(module, {imports}).exports;

            {script}
        }})().then((value) => document.getElementById('a').textContent = value, (error) => document.getElementById('a').textContent = error);</script>"
    ));
    let end = Instant::now() + std::time::Duration::from_secs(20);
    while text(&page, "a").is_empty() && Instant::now() < end {
        settle(&mut page);
    }

    text(&page, "a")
}

const PAUSER: &str = r#"(module
    (import "env" "ask" (func $ask (param i32) (result i32)))
    (import "env" "name" (func $name (param externref) (result externref)))
    (import "env" "churn" (func $churn))
    (type $box (struct (field (mut i32))))
    (func (export "sum") (param i32) (result i32) (local $total i32)
        (loop $more
            (local.set $total (i32.add (local.get $total) (call $ask (local.get 0))))
            (br_if $more (local.tee 0 (i32.sub (local.get 0) (i32.const 1)))))
        (local.get $total))
    (func (export "hold") (param i32) (param externref) (result i32 externref) (local $box (ref null $box))
        (local.set $box (struct.new $box (local.get 0)))
        (local.set 1 (call $name (local.get 1)))
        (call $churn)
        (i32.add (struct.get $box 0 (local.get $box)) (call $ask (i32.const 1)))
        (local.get 1))
    (func (export "litter") (param i32) (loop $more
        (drop (struct.new $box (local.get 0)))
        (br_if $more (local.tee 0 (i32.sub (local.get 0) (i32.const 1)))))))"#;

#[test]
fn calls_pause_until_a_script_is_done() {
    let imports = "{ env: { ask: later((x) => wait(x * 2)), name: later(async (x) => x + '!'), churn() {} } }";
    let script = "const sum = WebAssembly.promising(it.sum);
        const all = await Promise.all([sum(3), sum(4), sum(5)]);

        return [all.join('/'), await WebAssembly.promising(it.hold)(5, 'hi'), await failure(() => it.sum(1))]";
    assert_eq!(run_paused(PAUSER, imports, script), "12/20/30,7,hi!,SuspendError");
}

#[test]
fn paused_calls_keep_their_objects() {
    let imports = "(globalThis.own = {}, { env: { ask: later(() => { own.it.litter(1000000); return wait(1); }),
        name: later((x) => { own.it.litter(1000000); return wait(x); }), churn() { own.it.litter(1000000); } } })";
    let script = "own.it = it;
        const thing = { tag: 'kept' };
        const holds = [1, 2, 3].map((x) => WebAssembly.promising(it.hold)(x, thing));
        it.litter(3000000);
        const all = await Promise.all(holds);

        return all.map(([sum, held]) => sum + (held === thing ? held.tag : 'lost'))";
    assert_eq!(run_paused(PAUSER, imports, script), "2kept,3kept,4kept");
}

#[test]
fn paused_calls_fail_like_promises() {
    let imports = "(globalThis.own = {}, { env: { ask: later((x) => own.answer(x)), name: (x) => x, churn() {} } })";
    let script = "const sum = WebAssembly.promising(it.sum);
        own.answer = () => Promise.reject(new RangeError('no'));
        const refused = await failure(() => sum(1));
        own.answer = () => { throw new SyntaxError('no'); };
        const thrown = await failure(() => sum(1));
        own.answer = (x) => x === 1 ? it.sum(7) : 5;
        const nested = await failure(() => sum(1));

        return [refused, thrown, nested, await failure(() => WebAssembly.promising(() => 1)), await failure(() => WebAssembly.Suspending(() => 1))]";
    assert_eq!(run_paused(PAUSER, imports, script), "RangeError,SyntaxError,SuspendError,TypeError,TypeError");
}

#[test]
fn pages_close_with_paused_calls() {
    let bytes = wat::parse_str(PAUSER).unwrap();
    for ending in ["", "globalThis.kept = [it, never];", "it = null;"] {
        let page = open(&format!(
            "<p id=a></p><script>
                const never = [];
                const ask = new WebAssembly.Suspending(() => new Promise((resolve) => never.push(resolve)));
                const module = new WebAssembly.Module(new Uint8Array({bytes:?}));
                let it = new WebAssembly.Instance(module, {{ env: {{ ask, name: (x) => x, churn() {{}} }} }}).exports;
                for(let k = 0; k < 20; k++) {{
                    WebAssembly.promising(it.sum)(3);
                    WebAssembly.promising(it.hold)(3, {{ it }});
                }}

                document.getElementById('a').textContent = never.length;
                {ending}
            </script>"
        ));
        assert_eq!(text(&page, "a"), "40");
    }
}

#[test]
fn compiled_memory_grows_in_place() {
    let script = "const memory = new WebAssembly.Memory({ initial: 1, maximum: 4 });
        const buffer = memory.toResizableBuffer();
        const bytes = new Uint8Array(buffer);
        const sizes = [buffer.maxByteLength, bytes.length];
        memory.grow(1);
        sizes.push(bytes.length);
        buffer.resize(3 * 65536);
        bytes[150000] = 9;

        return [...sizes, memory.grow(0), bytes.length, new Uint8Array(memory.buffer)[150000], memory.buffer === buffer,
            failure(() => buffer.resize(65536)).name, failure(() => buffer.transfer()).name, memory.toFixedLengthBuffer().resizable, buffer.detached]";
    assert_eq!(run_module("(module)", "{}", script), "262144,65536,131072,3,196608,9,true,RangeError,TypeError,false,true");
}

#[test]
fn scope_means_the_asked_element() {
    let mut page = open("<div id=a><p><b></b></p><b></b></div><p id=answer></p>");
    let script = "(() => { const a = document.getElementById('a'); return [a.querySelectorAll(':scope > b').length, a.querySelectorAll(':scope b').length, a.matches(':scope')]; })()";
    page.run_source(&format!("document.getElementById('answer').textContent = String({script})"));
    assert_eq!(text(&page, "answer"), "1,2,true");
}

#[test]
fn a_drawing_without_a_size_fills_its_block() {
    let mut page = open("<div style='width:200px'><svg id=a viewBox='0 0 24 12'></svg></div><div style='width:200px;display:flex'><svg id=b viewBox='0 0 24 12'></svg></div><p id=answer></p>");
    page.run_source("document.getElementById('answer').textContent = [a, b].map((one) => one.getBoundingClientRect()).map((area) => area.width + 'x' + area.height)");
    assert_eq!(text(&page, "answer"), "200x100,200x100");
}

#[test]
fn scripts_reach_into_blank_frames() {
    let mut page = open("<iframe id=f></iframe><p id=answer></p>");
    page.run_source(
        "const frame = f;
        const inside = frame.contentDocument;
        inside.body.innerHTML = '<i id=x>one</i>';
        const moved = document.createElement('b');
        inside.body.append(moved);
        const seen = [inside.getElementById('x').textContent, moved.ownerDocument === inside, frame.contentWindow.Array === Array];
        document.body.append(moved);
        seen.push(moved.ownerDocument === document, inside.querySelector('b'), frame.contentWindow.parent === window);
        frame.remove();
        seen.push(frame.contentWindow);
        document.getElementById('answer').textContent = seen.join('|');",
    );
    assert_eq!(text(&page, "answer"), "one|true|false|true||true|");
}

#[test]
fn frames_can_be_written() {
    let mut page = open("<iframe id=f></iframe><p id=answer></p>");
    page.run_source(
        "const inside = f.contentDocument;
        inside.open();
        inside.write('<p id=a>A</p><script>var made = 7;');
        const early = f.contentWindow.made;
        inside.write('<\\/script><p>end');
        inside.close();
        document.getElementById('answer').textContent = [early, f.contentWindow.made, inside.body.lastChild.textContent].join('|');",
    );
    assert_eq!(text(&page, "answer"), "|7|end");
}

#[test]
fn patterns_and_measures_follow_the_rules() {
    let mut page = open("<p id=answer></p>");
    page.run_source(
        "const plan = new URLPattern({ pathname: '/:type(foo|bar)/x-:n.html' });
        const found = plan.exec('https://example.com/foo/x-3.html').pathname.groups;
        const start = performance.measure('a', 'navigationStart').startTime;
        const fails = [() => performance.measure('b', 'nope'), () => new URLPattern({ pathname: '/(' })].map((run) => {
            try {
                return run() && 'fine';
            } catch(e) {
                return e.name;
            }
        });
        document.getElementById('answer').textContent = [found.type, found.n, plan.test('https://example.com/baz/x-3.html'), start, ...fails, /^x-[a]$/v.test('x-a')].join('|');",
    );
    assert_eq!(text(&page, "answer"), "foo|3|false|0|SyntaxError|TypeError|true");
}
