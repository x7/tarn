use std::io::Read;
use std::rc::Rc;

use rquickjs::convert::List;
use rquickjs::function::IntoJsFunc;
use rquickjs::{ArrayBuffer, Ctx, Function, IntoJs, Object, TypedArray};
use url::Url;

use crate::dom::{Element, NodeData, NodeId, ROOT, html_name, name_in, tag_of};
use crate::messages::Change;
use crate::net::{Mode, Request, Response, Trust, USER_AGENT, decode_text};
use crate::page::Page;
use crate::realms::{InRealm, by_id, name_of, on_tag};
use crate::script::{evaluate, is_logging, on_page, time_zone};
use crate::style;
use crate::wasm::{Budget, Halt};
use crate::webapi::Align;
use stylo_dom::ElementState;

const INFLATE_LIMIT: u64 = 64 * 1024 * 1024;

pub type Reply = (u16, String, Vec<Vec<String>>, Vec<u8>);

#[derive(Default)]
pub struct Bytes(pub Vec<u8>);

impl<'js> IntoJs<'js> for Bytes {
    fn into_js(self, ctx: &Ctx<'js>) -> rquickjs::Result<rquickjs::Value<'js>> {
        ArrayBuffer::new(ctx.clone(), self.0).map(|buffer| buffer.into_value())
    }
}

pub fn on_node<R: Default>(id: u32, run: impl FnOnce(&mut Page, NodeId) -> R) -> R {
    on_tag(tag_of(id), || {
        on_page(|page| match NodeId::from_raw(id).filter(|node| page.dom.contains(*node)) {
            Some(node) => run(page, node),
            None => R::default(),
        })
    })
}

fn raw(node: Option<NodeId>) -> u32 {
    node.map_or(0, name_of)
}

fn raws(nodes: impl IntoIterator<Item = NodeId>) -> Vec<u32> {
    nodes.into_iter().map(name_of).collect()
}

pub fn view<'a>(source: &'a TypedArray<u8>) -> &'a [u8] {
    unsafe { source.as_bytes() }.unwrap_or_default()
}

fn bytes_of(source: &TypedArray<u8>) -> Vec<u8> {
    view(source).to_vec()
}

fn kind(id: u32) -> u32 {
    on_node(id, |page, node| match &page.dom.node(node).data {
        NodeData::Element(_) => 1,
        NodeData::Text(_) => 3,
        NodeData::Comment(_) => 8,
        NodeData::Document => 9,
        NodeData::Fragment | NodeData::Shadow(_) => 11,
        NodeData::Free => 0,
    })
}

fn step(id: u32, direction: u32) -> u32 {
    on_node(id, |page, node| {
        let node = page.dom.node(node);

        raw(match direction {
            0 => node.parent,
            1 => node.first_child,
            2 => node.last_child,
            3 => node.next,
            _ => node.prev,
        })
    })
}

fn children(id: u32, only_elements: bool) -> Vec<u32> {
    on_node(id, |page, node| {
        raws(page.dom.children(node).filter(|child| !only_elements || page.dom.element(*child).is_some()))
    })
}

fn by_tag(id: u32, name: String) -> Vec<u32> {
    let (prefix, local) = name.split_once(':').map_or((None, name.as_str()), |(prefix, local)| (Some(prefix), local));
    let fits = |element: &Element| {
        let is_named = element.tag().eq_ignore_ascii_case(local) && prefix.is_none_or(|prefix| element.name.prefix.as_deref() == Some(prefix));

        name == "*" || is_named || prefix.is_some() && element.tag() == name
    };

    on_node(id, |page, node| {
        raws(page.dom.descendants(node).filter(|other| {
            page.dom.element(*other).is_some_and(fits)
        }))
    })
}

fn by_class(id: u32, names: String) -> Vec<u32> {
    let names: Vec<&str> = names.split_ascii_whitespace().collect();

    on_node(id, |page, node| {
        raws(page.dom.descendants(node).filter(|other| {
            let element = page.dom.element(*other);

            element.is_some_and(|element| {
                !names.is_empty() && names.iter().all(|name| element.classes.iter().any(|class| **class == **name))
            })
        }))
    })
}

fn is_before(first: u32, second: u32) -> bool {
    on_node(first, |page, first| {
        let Some(second) = NodeId::from_raw(second).filter(|node| page.dom.contains(*node)) else {
            return false;
        };

        let trail = |node: NodeId| page.dom.ancestors(node).collect::<Vec<_>>();
        let (from, to) = (trail(first), trail(second));
        let shared = from.iter().rev().zip(to.iter().rev()).take_while(|(a, b)| a == b).count();
        if shared == 0 || shared == from.len() || shared == to.len() {
            return shared == from.len();
        }

        let (left, right) = (from[from.len() - 1 - shared], to[to.len() - 1 - shared]);

        std::iter::successors(page.dom.node(left).next, |node| page.dom.node(*node).next).any(|node| node == right)
    })
}

fn html(id: u32, outer: bool) -> String {
    on_node(id, |page, node| {
        let mut out = String::new();
        match outer {
            true => page.dom.serialize(node, &mut out),
            false => page.dom.serialize_children(node, &mut out),
        }

        out
    })
}

fn url_parts(url: &Url) -> Vec<String> {
    let host = url.host_str().unwrap_or("").to_string();
    let port = url.port().map(|port| port.to_string()).unwrap_or_default();
    let with_port = match port.is_empty() {
        true => host.clone(),
        false => format!("{host}:{port}"),
    };
    let marked = |mark: &str, part: Option<&str>| {
        part.filter(|part| !part.is_empty()).map(|part| format!("{mark}{part}")).unwrap_or_default()
    };

    vec![
        url.to_string(),
        format!("{}:", url.scheme()),
        with_port,
        host,
        port,
        url.path().to_string(),
        marked("?", url.query()),
        marked("#", url.fragment()),
        url.origin().ascii_serialization(),
        url.username().to_string(),
        url.password().unwrap_or("").to_string(),
    ]
}

fn parse_url(address: String, base: String) -> Vec<String> {
    let parsed = match base.is_empty() {
        true => Url::parse(&address),
        false => Url::parse(&base).and_then(|base| base.join(&address)),
    };

    parsed.map_or_else(|_| Vec::new(), |url| url_parts(&url))
}

fn change_url(address: String, part: String, value: String) -> Vec<String> {
    let Ok(mut url) = Url::parse(&address) else {
        return Vec::new();
    };

    let after = |mark: char| Some(value.strip_prefix(mark).unwrap_or(&value)).filter(|text| !text.is_empty());
    match part.as_str() {
        "href" => return parse_url(value, String::new()),
        "protocol" => drop(url.set_scheme(value.trim_end_matches(':'))),
        "host" => {
            let (host, port) = value.split_once(':').unwrap_or((&value, ""));
            let _ = url.set_host(Some(host));
            let _ = url.set_port(port.parse().ok());
        }
        "hostname" => drop(url.set_host(Some(&value))),
        "port" => drop(url.set_port(value.parse().ok())),
        "pathname" => url.set_path(&value),
        "search" => url.set_query(after('?')),
        "hash" => url.set_fragment(after('#')),
        "username" => drop(url.set_username(&value)),
        "password" => drop(url.set_password(Some(&value))),
        _ => {}
    }

    url_parts(&url)
}

fn digest(name: String, data: TypedArray<u8>) -> Option<Bytes> {
    let algorithm = match name.as_str() {
        "SHA-1" => &ring::digest::SHA1_FOR_LEGACY_USE_ONLY,
        "SHA-256" => &ring::digest::SHA256,
        "SHA-384" => &ring::digest::SHA384,
        "SHA-512" => &ring::digest::SHA512,
        _ => return None,
    };
    let result = ring::digest::digest(algorithm, view(&data));

    Some(Bytes(result.as_ref().to_vec()))
}

fn random(count: usize) -> Bytes {
    use ring::rand::SecureRandom;

    let mut bytes = vec![0; count.min(65536)];
    let _ = ring::rand::SystemRandom::new().fill(&mut bytes);

    Bytes(bytes)
}

fn decode(data: TypedArray<u8>, label: String) -> String {
    let encoding = encoding_rs::Encoding::for_label(label.as_bytes()).unwrap_or(encoding_rs::UTF_8);

    encoding.decode(view(&data)).0.into_owned()
}

fn to_base64(data: TypedArray<u8>) -> String {
    use base64::Engine;

    base64::engine::general_purpose::STANDARD.encode(view(&data))
}

fn from_base64(text: String) -> Bytes {
    use base64::Engine;

    let config = base64::engine::GeneralPurposeConfig::new()
        .with_decode_allow_trailing_bits(true)
        .with_decode_padding_mode(base64::engine::DecodePaddingMode::Indifferent);
    let engine = base64::engine::GeneralPurpose::new(&base64::alphabet::STANDARD, config);

    Bytes(engine.decode(text).unwrap_or_default())
}

fn adopt(id: u32) -> Vec<u32> {
    let home = on_page(|page| page.id);
    let moved = on_node(id, |source, node| {
        source.remove_node(node);

        by_id(home).map(|seat| unsafe { &mut *seat.page }.dom.move_in(&source.dom, node).1)
    });

    moved.unwrap_or_default()
}

fn run_inserted(ctx: Ctx) {
    while let Some((node, source)) = on_page(|page| page.next_inserted()) {
        let before = on_page(|page| page.enter_script(Some(node)));
        let result = evaluate(&ctx, &source, "inline script");
        on_page(|page| page.enter_script(before));
        if result.is_err() && is_logging() {
            eprintln!("inline script: {:?}", ctx.catch());
        }
    }
}

fn store(session: bool, action: u32, name: String, value: String) {
    let change = match action {
        1 => Change::Set(name, value),
        2 => Change::Remove(name),
        _ => Change::Clear,
    };
    on_page(|page| page.store(session, change));
}

pub fn define<'js, P, F: IntoJsFunc<'js, P> + 'js>(target: &Object<'js>, name: &str, run: F) {
    let function = Function::new(target.ctx().clone(), InRealm(run));
    let _ = function.and_then(|function| target.set(name, function));
}

fn deflate(format: String, data: TypedArray<u8>) -> Bytes {
    use flate2::Compression;
    use flate2::read::{DeflateEncoder, GzEncoder, ZlibEncoder};

    let bytes = view(&data);
    let level = Compression::default();
    let mut out = Vec::new();
    let _ = match format.as_str() {
        "gzip" => GzEncoder::new(bytes, level).read_to_end(&mut out),
        "deflate" => ZlibEncoder::new(bytes, level).read_to_end(&mut out),
        _ => DeflateEncoder::new(bytes, level).read_to_end(&mut out),
    };

    Bytes(out)
}

fn inflate(format: String, data: TypedArray<u8>) -> Option<Bytes> {
    use flate2::read::{DeflateDecoder, GzDecoder, ZlibDecoder};

    let bytes = view(&data);
    let mut out = Vec::new();
    let limit = INFLATE_LIMIT;
    let done = match format.as_str() {
        "gzip" => GzDecoder::new(bytes).take(limit).read_to_end(&mut out),
        "deflate" => ZlibDecoder::new(bytes).take(limit).read_to_end(&mut out),
        _ => DeflateDecoder::new(bytes).take(limit).read_to_end(&mut out),
    };

    done.ok().map(|_| Bytes(out))
}

fn script_call_at(
    page: &Page,
    method: String,
    address: &str,
    headers: Vec<Vec<String>>,
    body: Option<TypedArray<u8>>,
    trust: String,
) -> Option<Request> {
    let url = page.join(address)?;

    Some(script_call(url, method, headers, body.map(|body| bytes_of(&body)), trust))
}

pub fn script_call(url: Url, method: String, headers: Vec<Vec<String>>, body: Option<Vec<u8>>, trust: String) -> Request {
    let headers = headers.into_iter().filter_map(|pair| <[String; 2]>::try_from(pair).ok());
    let body = body.filter(|_| method != "GET" && method != "HEAD");

    Request {
        method,
        headers: headers.map(|[name, value]| (name, value)).collect(),
        body,
        mode: Mode::Script,
        trust: Trust::named(&trust),
        ..Request::get(url)
    }
}

pub fn reply(response: Option<Response>) -> Reply {
    let Some(response) = response else {
        return (0, String::new(), Vec::new(), Vec::new());
    };

    let headers = response.headers.into_iter().map(|(name, value)| vec![name, value]).collect();
    let is_text = response.content_type.to_ascii_lowercase().contains("charset") && !response.content_type.to_ascii_lowercase().contains("utf-8");
    let body = match is_text {
        true => decode_text(&response.body, &response.content_type).into_bytes(),
        false => response.body,
    };

    (response.status, response.url.to_string(), headers, body)
}

pub fn table<'js>(ctx: &Ctx<'js>, halt: Halt, budget: Rc<Budget>) -> rquickjs::Result<Object<'js>> {
    let native = Object::new(ctx.clone())?;
    define_tree(&native);
    define_changes(&native);
    define_fields(&native);
    define_styles(&native);
    define_page(&native);
    define_network(&native);
    define_text(&native);
    crate::drawing::define_canvas(&native);
    crate::films::define_films(&native);
    crate::frames::define_frames(&native);
    crate::realms::define_realms(&native);
    crate::workers::define_links(&native);
    crate::service::define_service(&native);
    crate::fullscreen::define_fullscreen(&native);
    crate::streams::define_streams(&native);
    crate::webgl::define_webgl(&native);
    crate::parking::define_parking(&native);
    crate::wasm::define_wasm(&native, halt, budget);

    Ok(native)
}

fn define_tree(native: &Object) {
    define(native, "kind", kind);
    define(native, "step", step);
    define(native, "children", children);
    define(native, "byTag", by_tag);
    define(native, "byClass", by_class);
    define(native, "byId", |name: String| on_page(|page| raw(page.dom.by_id(&name))));
    define(native, "byName", |name: String| on_page(|page| raw(page.dom.by_name(&name))));
    define(native, "isBefore", is_before);
    define(native, "html", html);
    define(native, "version", || on_page(|page| page.dom.version));
    define(native, "tag", |id: u32| on_node(id, |page, node| page.dom.node(node).tag().to_string()));
    define(native, "space", |id: u32| {
        on_node(id, |page, node| page.dom.element(node).map_or(String::new(), |element| element.name.ns.to_string()))
    });
    define(native, "attachShadow", |id: u32, is_open: bool| on_node(id, |page, node| raw(page.add_shadow(node, is_open))));
    define(native, "shadow", |id: u32| on_node(id, |page, node| raw(page.dom.shadow_of(node))));
    define(native, "shadowHost", |id: u32| on_node(id, |page, node| raw(page.dom.node(node).shadow_root().map(|root| root.host))));
    define(native, "isOpen", |id: u32| on_node(id, |page, node| page.dom.node(node).shadow_root().is_some_and(|root| root.is_open)));
    define(native, "slotted", |id: u32| on_node(id, |page, node| raws(page.slotted(node).into_iter())));
    define(native, "slotOf", |id: u32| on_node(id, |page, node| raw(page.slot_of(node))));
    define(native, "customs", |id: u32| on_node(id, |page, node| raws(page.customs(node).into_iter())));
    define(native, "setDefined", |id: u32| on_node(id, |page, node| page.set_state(node, ElementState::DEFINED, true)));
    define(native, "adoptSheets", |id: u32, texts: Vec<String>| on_node(id, |page, node| page.adopt_texts(node, &texts)));
    define(native, "setState", |id: u32, name: String, on: bool| {
        let flag = match name.as_str() {
            "modal" => ElementState::MODAL,
            "popover" => ElementState::POPOVER_OPEN,
            _ => ElementState::INDETERMINATE,
        };

        on_node(id, |page, node| page.set_state(node, flag, on));
    });
    define(native, "hasShadows", || on_page(|page| !page.dom.hosts.is_empty()));
    define(native, "eventPath", |id: u32, crosses: bool, related: u32| {
        on_node(id, |page, node| page.event_path(node, crosses, NodeId::from_raw(related)))
    });
    define(native, "rootOf", |id: u32| on_node(id, |page, node| raw(page.dom.tree_ancestors(node).last())));
    define(native, "sheetStamp", |id: u32| on_node(id, |page, node| page.sheet_stamp(node)));
    define(native, "sheetRules", |id: u32| on_node(id, |page, node| page.sheet_rules(node)));
    define(native, "parseRules", |text: String| on_page(|page| page.parsed_rules(&text)));
    define(native, "insertRule", |id: u32, text: String, index: u32| on_node(id, |page, node| page.insert_rule(node, &text, index as usize)));
    define(native, "deleteRule", |id: u32, index: u32| on_node(id, |page, node| page.delete_rule(node, index as usize)));
    define(native, "connected", |id: u32| on_node(id, |page, node| page.dom.is_ancestor(ROOT, node)));
    define(native, "lineage", |id: u32| on_node(id, |page, node| raws(page.dom.tree_ancestors(node))));
    define(native, "contains", |id: u32, other: u32| {
        on_node(id, |page, node| {
            NodeId::from_raw(other).is_some_and(|other| page.dom.contains(other) && page.dom.tree_ancestors(other).any(|above| above == node))
        })
    });
    define(native, "text", |id: u32| on_node(id, |page, node| page.dom.text_content(node)));
    define(native, "shownText", |id: u32| on_node(id, |page, node| page.shown_text(node)));
    define(native, "attribute", |id: u32, name: String| {
        on_node(id, |page, node| page.dom.element(node).and_then(|element| element.attr(&name)).map(str::to_string))
    });
    define(native, "attributes", |id: u32| {
        on_node(id, |page, node| {
            let element = page.dom.element(node);

            element.map_or(Vec::new(), |element| element.attrs.iter().map(|attr| attr.name.to_string()).collect())
        })
    });
    define(native, "query", |id: u32, selector: String, first: bool| {
        on_node(id, |page, node| raws(page.styles.query(&page.dom, node, &selector, first)))
    });
    define(native, "matches", |id: u32, selector: String| {
        on_node(id, |page, node| page.styles.matches(&page.dom, node, &selector))
    });
    define(native, "closest", |id: u32, selector: String| {
        on_node(id, |page, node| raw(page.styles.closest(&page.dom, node, &selector)))
    });
    define(native, "deflate", deflate);
    define(native, "inflate", inflate);
    define(native, "isSelector", |selector: String| on_page(|page| page.styles.is_selector(&selector)));
}

fn define_changes(native: &Object) {
    define(native, "create", |name: String| on_page(|page| page.dom.create_element(html_name(&name)).raw()));
    define(native, "createIn", |space: String, name: String| {
        on_page(|page| page.dom.create_element(name_in(&space, &name)).raw())
    });
    define(native, "createText", |text: String| on_page(|page| page.dom.create_text(&text).raw()));
    define(native, "createComment", |text: String| on_page(|page| page.dom.create_comment(&text).raw()));
    define(native, "createFragment", || on_page(|page| page.dom.create_fragment().raw()));
    define(native, "parseXml", |text: String| on_page(|page| raw(page.dom.import_xml(&text))));
    define(native, "adopt", adopt);
    define(native, "contentType", || on_page(|page| page.content_type()));
    define(native, "stage", || on_page(|page| page.stage_name().to_string()));
    define(native, "prefix", |id: u32| {
        on_node(id, |page, node| page.dom.element(node).and_then(|element| element.name.prefix.as_ref()).map(|prefix| prefix.to_string()))
    });
    define(native, "parseDocument", |text: String| on_page(|page| page.dom.import_document(&text).raw()));
    define(native, "clone", |id: u32, deep: bool| {
        on_node(id, |page, node| {
            let copy = page.dom.clone_node(node, deep);
            page.dom.settle_sections(copy);

            copy.raw()
        })
    });
    define(native, "insert", |parent: u32, child: u32, before: u32| {
        on_node(parent, |page, parent| {
            if let Some(child) = NodeId::from_raw(child).filter(|child| page.dom.contains(*child)) {
                page.insert_node(parent, child, NodeId::from_raw(before));
            }
        })
    });
    define(native, "moveChildren", |from: u32, to: u32| {
        on_node(from, |page, from| {
            let Some(to) = NodeId::from_raw(to).filter(|to| page.dom.contains(*to)) else {
                return;
            };

            for child in page.dom.children(from).collect::<Vec<_>>() {
                page.dom.append(to, child);
            }
        })
    });
    define(native, "remove", |id: u32| on_node(id, |page, node| page.remove_node(node)));
    define(native, "setText", |id: u32, text: String| on_node(id, |page, node| page.set_text(node, &text)));
    define(native, "setHtml", |id: u32, markup: String| on_node(id, |page, node| page.set_html(node, &markup)));
    define(native, "setAttribute", |id: u32, name: String, value: String| {
        on_node(id, |page, node| page.script_attr(node, &name, Some(&value)))
    });
    define(native, "removeAttribute", |id: u32, name: String| {
        on_node(id, |page, node| page.script_attr(node, &name, None))
    });
    define(native, "write", |markup: String| on_page(|page| page.write_markup(&markup)));
    define(native, "rewrite", |markup: String| on_page(|page| page.rewrite(&markup)));
    define(native, "finishWriting", || on_page(|page| page.finish_writing()));
    define(native, "runInserted", run_inserted);
    define(native, "currentScript", || on_page(|page| raw(page.current_script())));
}

fn define_fields(native: &Object) {
    define(native, "value", |id: u32| on_node(id, |page, node| page.field_value(node)));
    define(native, "setValue", |id: u32, value: String| on_node(id, |page, node| page.set_field(node, &value)));
    define(native, "checked", |id: u32| on_node(id, |page, node| page.is_checked(node)));
    define(native, "setChecked", |id: u32, on: bool| on_node(id, |page, node| page.set_checked(node, on)));
    define(native, "isSelected", |id: u32| on_node(id, |page, node| page.is_selected(node)));
    define(native, "pick", |id: u32, on: bool| on_node(id, |page, node| page.pick(node, on)));
    define(native, "pickOnly", |id: u32, option: u32| on_node(id, |page, node| page.pick_only(node, NodeId::from_raw(option))));
    define(native, "toggle", |id: u32| on_node(id, |page, node| raws(page.toggle(node))));
    define(native, "untoggle", |id: u32, old: Vec<u32>| on_node(id, |page, node| page.untoggle(node, &old)));
    define(native, "caret", |id: u32| on_node(id, |page, node| page.caret_range(node)));
    define(native, "setCaret", |id: u32, start: f64, end: f64| {
        on_node(id, |page, node| page.set_caret_range(node, start.max(0.0) as usize, end.max(0.0) as usize))
    });
    define(native, "focused", || on_page(|page| raw(page.focused())));
    define(native, "focus", |id: u32, on: bool| on_node(id, |page, node| page.script_focus(node, on)));
    define(native, "click", |id: u32| on_node(id, |page, node| page.queue_click(node)));
    define(native, "submit", |id: u32, submitter: u32| {
        on_node(id, |page, node| page.queue_submit(node, NodeId::from_raw(submitter)))
    });
    define(native, "fields", |id: u32| on_node(id, |page, node| raws(page.fields_of(node))));
    define(native, "explain", |id: u32, text: String| on_node(id, |page, node| page.explain(node, text)));
    define(native, "resetForm", |id: u32| on_node(id, |page, node| page.reset_form(node)));
    define(native, "formEntries", |id: u32, submitter: u32| {
        on_node(id, |page, node| {
            let entries = page.form_entries(node, NodeId::from_raw(submitter));

            entries.into_iter().map(|(name, value)| vec![name, value]).collect::<Vec<_>>()
        })
    });
}

fn define_styles(native: &Object) {
    define(native, "computed", |id: u32, name: String, part: String| {
        on_node(id, |page, node| page.computed_text(node, &name, &part))
    });
    define(native, "knowsProperty", |name: String| style::knows_property(&name));
    define(native, "isDeclaration", |name: String, value: String| {
        on_page(|page| page.styles.is_declaration(&name, &value))
    });
    define(native, "supports", |condition: String| on_page(|page| page.styles.supports(&condition)));
    define(native, "media", |query: String| on_page(|page| page.styles.media_matches(&query)));
    define(native, "rect", |id: u32| on_node(id, |page, node| page.client_rect(node)));
    define(native, "hasBox", |id: u32| on_node(id, |page, node| page.has_box(node)));
    define(native, "metrics", |id: u32| on_node(id, |page, node| page.box_metrics(node)));
    define(native, "offsets", |id: u32| on_node(id, |page, node| page.box_offsets(node)));
    define(native, "contentSize", |id: u32| on_node(id, |page, node| page.content_size(node)));
    define(native, "elementAt", |x: f64, y: f64| on_page(|page| raw(page.element_at(x as f32, y as f32))));
    define(native, "imageState", |id: u32| on_node(id, |page, node| page.image_state(node)));
}

fn want_font(family: String, text: String) {
    on_page(|page| {
        page.update();
        crate::fonts::with(|fonts| fonts.want_family(&family, &text));
        page.fetch_fonts();
    });
}

fn are_fonts_loading() -> bool {
    on_page(|page| {
        page.update();

        crate::fonts::with(|fonts| fonts.is_loading())
    })
}

fn define_page(native: &Object) {
    define(native, "wantFont", want_font);
    define(native, "fontsLoading", are_fonts_loading);
    define(native, "title", || on_page(|page| page.title.clone()));
    define(native, "setTitle", |title: String| on_page(|page| page.title = title));
    define(native, "address", || on_page(|page| page.url.to_string()));
    define(native, "base", || on_page(|page| page.resolve("")));
    define(native, "resolve", |address: String| on_page(|page| page.resolve(&address)));
    define(native, "referrer", || on_page(|page| page.referrer.clone()));
    define(native, "agent", || USER_AGENT.to_string());
    define(native, "quirks", || on_page(|page| page.is_quirky()));
    define(native, "isShown", || on_page(|page| page.visible));
    define(native, "view", || on_page(|page| page.view_numbers()));
    define(native, "scroll", |x: f64, y: f64| on_page(|page| page.script_scroll(x as f32, y as f32)));
    define(native, "scrollBox", |id: u32, x: f64, y: f64| {
        on_node(id, |page, node| page.scroll_box(node, x as f32, y as f32))
    });
    define(native, "reveal", |id: u32, down: String, across: String| {
        on_node(id, |page, node| page.bring_into_view(node, Align::named(&down), Align::named(&across)))
    });
    define(native, "navigate", |address: String, replace: bool| on_page(|page| page.queue_navigation(&address, replace)));
    define(native, "reload", || on_page(|page| page.queue_reload()));
    define(native, "openTab", |address: String| on_page(|page| page.open_tab(&address)));
    define(native, "setAddress", |address: String, replace: bool| on_page(|page| page.set_address(&address, replace)));
    define(native, "travel", |steps: i32| on_page(|page| page.queue_travel(steps)));
    define(native, "place", || on_page(|page| page.place as u32));
    define(native, "timer", |id: u32, delay: f64| on_page(|page| page.start_timer(id, delay)));
    define(native, "wantFrame", || on_page(|page| page.want_frame()));
    define(native, "arrival", || List(on_page(|page| page.arrival())));
    define(native, "loads", || {
        let loads = on_page(|page| page.take_loads());

        loads.into_iter().map(|load| List((load.url, load.kind, load.from, load.to, load.size as u32, load.status))).collect::<Vec<_>>()
    });
    define(native, "clock", || on_page(|page| page.opened.elapsed().as_secs_f64() * 1000.0));
    define(native, "selected", || on_page(|page| page.selected_text()));
    define(native, "clearSelection", || on_page(|page| page.clear_selection()));
    define(native, "copy", || on_page(|page| page.copy_text(page.selected_text())));
    define(native, "copyText", |text: String| on_page(|page| page.copy_text(text)));
    define(native, "isLogging", is_logging);
    define(native, "log", |text: String| {
        if is_logging() {
            eprintln!("{text}");
        }
    });
}

fn define_network(native: &Object) {
    define(native, "request", |id: u32, method: String, address: String, headers: Vec<Vec<String>>, body: Option<TypedArray<u8>>, trust: String, manner: String| {
        on_page(|page| {
            let request = script_call_at(page, method, &address, headers, body, trust);
            page.script_request(id, request.map(|request| request.in_manner(&manner)))
        })
    });
    define(native, "requestNow", |method: String, address: String, headers: Vec<Vec<String>>, body: Option<TypedArray<u8>>, trust: String| {
        let reply = on_page(|page| page.request_now(script_call_at(page, method, &address, headers, body, trust)));

        List((reply.0, reply.1, reply.2, Bytes(reply.3)))
    });
    define(native, "cookies", || on_page(|page| page.cookies()));
    define(native, "setCookie", |text: String| on_page(|page| page.set_cookie(text)));
    define(native, "stored", |session: bool| on_page(|page| page.take_stored(session)));
    define(native, "store", store);
}

fn define_text(native: &Object) {
    define(native, "parseUrl", parse_url);
    define(native, "changeUrl", change_url);
    define(native, "digest", digest);
    define(native, "random", random);
    define(native, "decode", decode);
    define(native, "encode", |text: String| Bytes(text.into_bytes()));
    define(native, "toBase64", to_base64);
    define(native, "fromBase64", from_base64);
    define(native, "zone", time_zone);
}
