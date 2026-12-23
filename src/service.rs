use rquickjs::{Object, TypedArray};
use url::Url;

use crate::messages::{Answered, Parcel, ServiceNews, ServiceOrder};
use crate::natives::{define, view};
use crate::net::{Response, is_trustworthy};
use crate::page::Page;
use crate::script::on_page;
use crate::workers::{Inbound, Out, copies, is_worker, on_desk, send_out};

fn order(id: u32, order: ServiceOrder) {
    send_out(Out::Service { id, order });
}

fn answer(event: u32, answer: Answered) {
    order(0, ServiceOrder::Answer { event, answer });
}

fn with_scope(id: u32, scope: &str, make: impl FnOnce(Url) -> ServiceOrder) {
    if let Ok(scope) = Url::parse(scope) {
        order(id, make(scope));
    }
}

fn respond(event: u32, status: u16, address: String, headers: Vec<Vec<String>>, body: TypedArray<u8>) {
    let headers: Vec<(String, String)> = headers.into_iter().filter_map(|pair| <[String; 2]>::try_from(pair).ok()).map(|[name, value]| (name, value)).collect();
    let content_type = headers.iter().find(|(name, _)| name == "content-type").map_or(String::new(), |(_, kind)| kind.clone());
    let made = match Url::parse(&address) {
        Ok(url) => Answered::Own(Response { url, status, content_type, headers, body: view(&body).to_vec() }),
        Err(_) => Answered::Fail("the service worker's answer has no address".to_string()),
    };
    answer(event, made);
}

pub fn define_service(native: &Object) {
    define(native, "isTrusted", || match is_worker() {
        true => on_desk(|desk| is_trustworthy(&desk.url)),
        false => on_page(|page| is_trustworthy(&page.url)),
    });
    define(native, "serviceState", || match is_worker() {
        true => on_desk(|desk| desk.service.clone()),
        false => on_page(|page| page.service.clone()),
    });
    define(native, "serviceRegister", |id: u32, address: String, scope: Option<String>, is_module: bool| {
        if let Ok(url) = Url::parse(&address) {
            order(id, ServiceOrder::Register { url, scope: scope.and_then(|scope| Url::parse(&scope).ok()), is_module });
        }
    });
    define(native, "serviceUpdate", |id: u32, scope: String| with_scope(id, &scope, ServiceOrder::Update));
    define(native, "serviceDrop", |id: u32, scope: String| with_scope(id, &scope, ServiceOrder::Drop));
    define(native, "servicePost", |to: u32, text: String, parts: Vec<TypedArray<u8>>, port: String| {
        order(0, ServiceOrder::Post { to, parcel: Parcel { text, parts: copies(parts), port } })
    });
    define(native, "serviceReady", |listens: bool| order(0, ServiceOrder::Ready { listens }));
    define(native, "serviceDone", |event: u32, is_good: bool| order(0, ServiceOrder::Done { event, is_good }));
    define(native, "serviceRespond", respond);
    define(native, "servicePass", |event: u32, address: Option<String>| answer(event, Answered::Pass(address.and_then(|address| Url::parse(&address).ok()))));
    define(native, "serviceRedirect", |event: u32, address: String| {
        answer(event, Url::parse(&address).map_or_else(|error| Answered::Fail(error.to_string()), Answered::Redirect))
    });
    define(native, "serviceFail", |event: u32, reason: String| answer(event, Answered::Fail(reason)));
    define(native, "servicePreload", |id: u32, scope: String, enabled: Option<bool>, value: Option<String>| {
        with_scope(id, &scope, |scope| ServiceOrder::Preload { scope, enabled, value })
    });
    define(native, "serviceRoutes", |rules: String| order(0, ServiceOrder::Routes(rules)));
    define(native, "serviceSync", |id: u32, scope: String, tag: Option<String>| with_scope(id, &scope, |scope| ServiceOrder::Sync { scope, tag }));
    define(native, "serviceSkip", || order(0, ServiceOrder::Skip));
    define(native, "serviceClaim", || order(0, ServiceOrder::Claim));
    define(native, "serviceClients", |id: u32| order(id, ServiceOrder::Clients));
    define(native, "clientPost", |to: String, text: String, parts: Vec<TypedArray<u8>>, port: String| {
        order(0, ServiceOrder::PostClient { to, parcel: Parcel { text, parts: copies(parts), port } })
    });
    define(native, "clientMove", |client: String, address: String| {
        if let Ok(url) = Url::parse(&address) {
            order(0, ServiceOrder::Move { client, url });
        }
    });
}

impl Page {
    pub fn service_news(&mut self, id: u32, news: ServiceNews) {
        match news {
            ServiceNews::Start { url, is_module } => self.start_service(url, is_module),
            ServiceNews::Told { kind, detail, parcel } => {
                if kind == "changed" {
                    self.service.clone_from(&detail);
                }

                self.receive_service(Inbound::Service { id, kind, detail, parcel });
            }
        }
    }
}
