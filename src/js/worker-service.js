const isService = native.isService();
class WorkerGlobalScope extends EventTarget {}
class ServiceWorkerGlobalScope extends WorkerGlobalScope {}

class ExtendableEvent extends Event {
    constructor(type, init) {
        super(type, init);
        keep(this, '__works', 0);
        keep(this, '__isGood', true);
        keep(this, '__end', null);
    }

    waitUntil(work) {
        if(!this.__works) {
            throw new DOMException('The event has already finished.', 'InvalidStateError');
        }

        this.__works += 1;
        Promise.resolve(work).catch(() => { this.__isGood = false; }).then(() => this.__finish());
    }

    __finish() {
        this.__works -= 1;
        if(!this.__works) {
            this.__end(this.__isGood);
        }
    }
}

class InstallEvent extends ExtendableEvent {
    addRoutes(rules) {
        const adding = addRoutes(rules);
        if(this.__works) {
            this.waitUntil(adding.catch(() => {}));
        }

        return adding;
    }
}

class SyncEvent extends ExtendableEvent {}
class ExtendableMessageEvent extends ExtendableEvent {}

class FetchEvent extends ExtendableEvent {
    constructor(type, init) {
        super(type, { cancelable: true, clientId: '', resultingClientId: '', replacesClientId: '', preloadResponse: Promise.resolve(), ...init });
        keep(this, '__answer', null);
        this.handled = new Promise((resolve, reject) => { keep(this, '__settle', { resolve, reject }); });
        this.handled.catch(() => {});
    }

    respondWith(response) {
        if(!this.dispatching || this.__answer) {
            throw new DOMException('The request already has an answer.', 'InvalidStateError');
        }

        this.__answer = Promise.resolve(response);
        this.stopImmediatePropagation();
        this.waitUntil(this.__answer);
    }
}

class Client {
    postMessage(data, transfer) { post(this.__line, data, transfer); }
}

class WindowClient extends Client {
    focus() { return Promise.resolve(this); }

    async navigate(address) {
        const { href, origin } = new URL(String(address), native.base());
        const isOurs = (await clients.matchAll()).some(({ id }) => id === this.id);
        if(href === 'about:blank' || !isOurs) {
            throw new TypeError('This page can\'t be sent there.');
        }

        native.clientMove(this.id, href);
        if(origin !== new URL(native.address()).origin) {
            return null;
        }

        return movedClient(href, 60);
    }
}

async function movedClient(url, tries) {
    const found = (await clients.matchAll({ includeUncontrolled: true })).find((client) => client.url === url);
    if(found || !tries) {
        return found ?? null;
    }

    await new Promise((resolve) => setTimeout(resolve, 50));

    return movedClient(url, tries - 1);
}

function clientFor({ id, url, isFramed }) {
    const client = Object.create(WindowClient.prototype);
    Object.assign(client, { id, url, type: 'window', frameType: isFramed ? 'nested' : 'top-level', focused: true, visibilityState: 'visible' });
    keep(client, '__line', { send: ({ text, parts }, port = '') => native.clientPost(id, text, parts, port) });

    return client;
}

class Clients {
    async get(id) { return (await this.matchAll({ includeUncontrolled: true })).find((client) => client.id === id); }

    async matchAll({ includeUncontrolled = false, type = 'window' } = {}) {
        const list = JSON.parse(await askServices((id) => native.serviceClients(id)));
        const shown = list.filter(({ isControlled }) => includeUncontrolled || isControlled);

        return ['window', 'all'].includes(type) ? shown.map(clientFor) : [];
    }

    async claim() {
        if(!['activating', 'activated'].includes(ownService.state)) {
            throw new DOMException('Only an active service worker can claim pages.', 'InvalidStateError');
        }

        native.serviceClaim();
    }

    async openWindow(address) {
        const { protocol } = new URL(String(address), native.base());
        if(!/^(https?|about):$/.test(protocol)) {
            throw new TypeError('This address can\'t be opened.');
        }

        throw new DOMException('Opening a window is not allowed here.', 'InvalidAccessError');
    }

}

const ownStart = isService ? JSON.parse(native.serviceState()) : { list: [], scope: '' };
const ownService = isService ? new ServiceWorker(ownStart.own, native.address()) : null;
let startFetching;
const canFetch = new Promise((resolve) => { startFetching = resolve; });

if(isService) {
    ownService.state = ownStart.stage;
    serviceWorkers.set(ownStart.own, ownService);
    registrationAt(ownStart.scope);
    ownStart.list.forEach((listing) => registrationNews(fillRegistration(listing)));
}

if(ownService?.state === 'activated') {
    startFetching();
}

function runEvent(id, event) {
    const finished = new Promise((resolve) => { event.__end = resolve; });
    event.__works = 1;
    window.dispatchEvent(event);
    Promise.resolve().then(() => event.__finish());

    return finished.then((isGood) => native.serviceDone(id, isGood));
}

function requestFrom({ url, method, headers, mode, destination, credentials, hasBody, referrer, policy, redirect }, parts) {
    const request = new Request(url, { method, headers, credentials, body: hasBody ? parts[0].slice() : undefined });
    const isMove = mode === 'navigate';

    return Object.assign(request, { mode, destination, redirect: isMove ? 'manual' : redirect || 'follow', referrer, referrerPolicy: policy });
}

const answerKinds = {
    error() { throw new TypeError('The service worker answered with an error.'); },
    opaque(id, response, request) {
        if(request.mode !== 'no-cors') {
            throw new TypeError('The service worker gave an answer this request may not read.');
        }

        native.servicePass(id, response.__from);
    },
    opaqueredirect(id, response, request) {
        if(request.redirect !== 'manual' || !response.__to) {
            throw new TypeError('The service worker gave a redirect this request may not follow.');
        }

        native.serviceRedirect(id, response.__to);
    }
};

const giveAnswer = async (id, event) => sendAnswer(id, await event.__answer, event.request);

async function sendAnswer(id, response, request) {
    if(!isA(response, Response) || response.bodyUsed) {
        throw new TypeError('The service worker did not answer with a usable response.');
    }

    if(answerKinds[response.type]) {
        answerKinds[response.type](id, response, request);
        return;
    }

    if(response.redirected && request.redirect !== 'follow') {
        throw new TypeError('The service worker answered with a redirected response.');
    }

    native.serviceRespond(id, response.status, response.url || request.url, [...response.headers], (await response.take()).slice());
}

function preload({ url, preload: value }, { headers, referrer, referrerPolicy }) {
    const loading = fetch(url, { headers: [...headers, ['service-worker-navigation-preload', value]], referrer, referrerPolicy, credentials: 'include', redirect: 'manual' });
    loading.catch(() => {});

    return loading;
}

async function answerFetch(id, detail, parts) {
    await canFetch;
    const plan = JSON.parse(detail);
    const isMove = plan.mode === 'navigate';
    const request = requestFrom(plan, parts);
    const source = routeSourceFor(plan);
    if(source === 'network') {
        native.servicePass(id, null);
        native.serviceDone(id, true);
        return;
    }

    if(source === 'cache' || typeof source === 'object') {
        await answerFromCache(id, source, request).catch((error) => native.serviceFail(id, String(error)));
        native.serviceDone(id, true);
        return;
    }

    const rival = source === 'race-network-and-fetch-handler' ? raceNetwork(request.clone()) : null;
    const event = new FetchEvent('fetch', {
        request, isTrusted: true, [isMove ? 'resultingClientId' : 'clientId']: plan.client,
        preloadResponse: plan.preload === null ? Promise.resolve() : preload(plan, request),
        ...plan.destination === 'worker' && { resultingClientId: 'worker-' + id }
    });
    const finished = runEvent(id, event);
    const settle = event.__settle;
    if(rival) {
        event.__answer = event.__answer ? Promise.any([rival, event.__answer]) : rival.catch(() => fetch(request));
    }

    if(event.__answer) {
        const given = giveAnswer(id, event).then(settle.resolve, (error) => {
            native.log('service worker: ' + error);
            native.serviceFail(id, String(error));
            settle.reject(error);
        });
        event.waitUntil(given);
        await given;
    }

    if(!event.__answer) {
        settle.resolve();
        event.defaultPrevented ? native.serviceFail(id, 'The service worker stopped the request.') : native.servicePass(id, null);
    }

    await finished;
}

function answerMessage(id, detail, text, parts, port) {
    if(port) {
        arrive(null, window, text, parts, port);
        native.serviceDone(id, true);
        return;
    }

    const sender = JSON.parse(detail);
    const { url } = sender;
    const source = clientFor(sender);
    const message = unpackMessage(text, parts, source.__line);
    runEvent(id, new ExtendableMessageEvent('message', { ...message, source, origin: new URL(url).origin, lastEventId: '', isTrusted: true }));
}

const isHeard = (type) => !!window[listeners]?.some((entry) => entry.type === type) || typeof window['on' + type] === 'function';
const serviceScopeHooks = {
    service(kind, id, detail, text, parts, port) {
        const steps = {
            install: () => runEvent(id, new InstallEvent('install', { isTrusted: true })),
            activate: () => runEvent(id, new ExtendableEvent('activate', { isTrusted: true })).then(startFetching),
            fetch: () => answerFetch(id, detail, parts),
            sync: () => runEvent(id, new SyncEvent('sync', { ...JSON.parse(detail), isTrusted: true })),
            message: () => answerMessage(id, detail, text, parts, port)
        };
        steps[kind] ? steps[kind]() : serviceNews[kind]?.(id, detail);
    },
    serviceStarted() { native.serviceReady(isHeard('fetch')); }
};
const serviceScope = {
    functions: {
        skipWaiting() {
            native.serviceSkip();

            return Promise.resolve();
        }
    },
    classes: { ...serviceClasses, ServiceWorkerGlobalScope, ExtendableEvent, InstallEvent, SyncEvent, ExtendableMessageEvent, FetchEvent, Client, WindowClient, Clients },
    values: { clients: new Clients(), registration: registrations.get(ownStart.scope), serviceWorker: ownService },
    handlers: ['install', 'activate', 'fetch', 'sync', 'message', 'messageerror', 'error', 'unhandledrejection', 'rejectionhandled']
};
