const serviceAskers = new Map();
let lastServiceAsk = 0;
const askServices = (run) => new Promise((resolve, reject) => {
    serviceAskers.set(++lastServiceAsk, { resolve, reject });
    run(lastServiceAsk);
});
const registrations = new Map();
const serviceWorkers = new Map();
const stageSlots = { installing: 'installing', installed: 'waiting', activating: 'active', activated: 'active' };
let serviceController = null;
let readyWaiters = [];

class ServiceWorker extends EventTarget {
    constructor(id, scriptURL) {
        super();
        Object.assign(this, { scriptURL, state: 'installing' });
        keep(this, '__line', { send: ({ text, parts }, port = '') => native.servicePost(id, text, parts, port) });
        keep(this, '__id', id);
        keep(this, '__told', '');
    }

    postMessage(data, transfer) { post(this.__line, data, transfer); }
}

handlerProperties(ServiceWorker.prototype, ['statechange', 'error']);

class NavigationPreloadManager {
    constructor(owner) { keep(this, '__owner', owner); }

    change(enabled, value) {
        if(!this.__owner.active) {
            return Promise.reject(new DOMException('There is no active service worker.', 'InvalidStateError'));
        }

        return askServices((id) => native.servicePreload(id, this.__owner.scope, enabled, value)).then(() => {});
    }

    enable() { return this.change(true, null); }
    disable() { return this.change(false, null); }

    setHeaderValue(value) {
        if(/[^\x00-\xff]|[\0\r\n]/.test(String(value))) {
            return Promise.reject(new TypeError('This header value isn\'t allowed.'));
        }

        return this.change(null, String(value));
    }

    getState() { return askServices((id) => native.servicePreload(id, this.__owner.scope, null, null)).then(JSON.parse); }
}

class SyncManager {
    constructor(owner) { keep(this, '__owner', owner); }

    register(tag) {
        if(!this.__owner.active) {
            return Promise.reject(new DOMException('There is no active service worker.', 'InvalidStateError'));
        }

        return askServices((id) => native.serviceSync(id, this.__owner.scope, String(tag))).then(() => {});
    }

    getTags() { return askServices((id) => native.serviceSync(id, this.__owner.scope, null)).then(JSON.parse); }
}

class ServiceWorkerRegistration extends EventTarget {
    constructor(scope) {
        super();
        Object.assign(this, { scope, installing: null, waiting: null, active: null, updateViaCache: 'imports' });
        this.navigationPreload = new NavigationPreloadManager(this);
        this.sync = new SyncManager(this);
        keep(this, '__told', null);
    }

    update() {
        if(typeof ownService !== 'undefined' && ownService.state === 'installing') {
            return Promise.reject(new DOMException('The service worker is still being installed.', 'InvalidStateError'));
        }

        return askServices((id) => native.serviceUpdate(id, this.scope)).then((answer) => {
            JSON.parse(answer).list.forEach((listing) => fillRegistration(listing));

            return this;
        });
    }

    unregister() { return askServices((id) => native.serviceDrop(id, this.scope)).then((answer) => answer === 'true'); }
}

handlerProperties(ServiceWorkerRegistration.prototype, ['updatefound']);

function registrationAt(scope) {
    if(!registrations.has(scope)) {
        registrations.set(scope, new ServiceWorkerRegistration(scope));
    }

    return registrations.get(scope);
}

function fillRegistration({ scope, slots }) {
    const target = registrationAt(scope);
    Object.assign(target, { installing: null, waiting: null, active: null });
    for(const { id, url, state } of slots) {
        const known = serviceWorkers.get(id) || new ServiceWorker(id, url);
        serviceWorkers.set(id, known);
        target[stageSlots[state]] = known;
        known.state = state;
        known.__told ||= state;
    }

    return target;
}

function registrationNews(registration) {
    const { installing, waiting, active, __told: told } = registration;
    const moved = [installing, waiting, active].filter((worker) => worker && worker.__told !== worker.state);
    moved.forEach((worker) => { worker.__told = worker.state; });
    registration.__told = installing;
    const news = moved.map((worker) => [worker, 'statechange']);

    return installing && installing !== told ? [[registration, 'updatefound'], ...news] : news;
}

function dropGone(list, news) {
    const scopes = new Set(list.map(({ scope }) => scope));
    const ids = new Set(list.flatMap(({ slots }) => slots.map(({ id }) => id)));
    for(const [scope, registration] of registrations) {
        if(!scopes.has(scope)) {
            Object.assign(registration, { installing: null, waiting: null, active: null });
            registrations.delete(scope);
        }
    }

    for(const [id, worker] of serviceWorkers) {
        if(!ids.has(id)) {
            serviceWorkers.delete(id);
            worker.state = 'redundant';
            news.push([worker, 'statechange']);
        }
    }
}

function registrationFor(address) {
    const { href } = new URL(address, native.base());
    const fitting = [...registrations.values()].filter(({ scope }) => href.startsWith(scope));

    return fitting.sort((one, other) => other.scope.length - one.scope.length)[0];
}

function answerReady() {
    const registration = registrationFor(native.address());
    if(registration?.active) {
        readyWaiters.splice(0).forEach((resolve) => resolve(registration));
    }
}

function applyServices(text) {
    const { list, controller } = JSON.parse(text);
    const news = list.flatMap((listing) => registrationNews(fillRegistration(listing)));
    dropGone(list, news);
    const holder = serviceWorkers.get(controller) || null;
    if(holder !== serviceController) {
        serviceController = holder;
        news.push([serviceContainer, 'controllerchange']);
    }

    news.forEach(([target, type]) => target.dispatchEvent(new Event(type)));
    answerReady();
}

function serviceAddress(text) {
    const url = new URL(String(text), native.base());
    if(!/^https?:$/.test(url.protocol) || /%2f|%5c/i.test(url.pathname)) {
        throw new TypeError('This address can\'t be used for a service worker.');
    }

    url.hash = '';

    return url.href;
}

const heldMessages = [];
let hearsServices = false;
const isDeaf = () => !hearsServices && typeof readyState !== 'undefined' && readyState === 'loading';

function hearServices() {
    hearsServices = true;
    heldMessages.splice(0).forEach((tell) => tell());
}

class ServiceWorkerContainer extends EventTarget {
    get controller() { return serviceController; }

    get ready() {
        const promise = this.__ready || keep(this, '__ready', new Promise((resolve) => readyWaiters.push(resolve)));
        answerReady();

        return promise;
    }

    register(address, options = {}) {
        return new Promise((resolve, reject) => {
            const script = serviceAddress(address);
            const scope = options.scope === undefined ? null : serviceAddress(options.scope);
            const asked = askServices((id) => native.serviceRegister(id, script, scope, options.type === 'module'));
            asked.then((answer) => resolve(fillRegistration(JSON.parse(answer).list[0]))).catch(reject);
        });
    }

    getRegistration(address = '') {
        return new Promise((resolve) => {
            if(isElsewhere(new URL(String(address), native.base()).href)) {
                throw new DOMException('This address belongs to another site.', 'SecurityError');
            }

            resolve(registrationFor(String(address)));
        });
    }

    getRegistrations() { return Promise.resolve([...registrations.values()]); }
    startMessages() { hearServices(); }
}

handlerProperties(ServiceWorkerContainer.prototype, ['controllerchange', 'message', 'messageerror']);
const { get: ownListener, set: setListener } = Object.getOwnPropertyDescriptor(ServiceWorkerContainer.prototype, 'onmessage');
Object.defineProperty(ServiceWorkerContainer.prototype, 'onmessage', {
    get: ownListener,
    set(value) {
        setListener.call(this, value);
        hearServices();
    },
    configurable: true,
    enumerable: true
});
const serviceContainer = new ServiceWorkerContainer();
const serviceErrors = (text) => {
    const [kind, reason] = JSON.parse(text);

    return kind === 'TypeError' ? new TypeError(reason) : new DOMException(reason, kind);
};

function answerService(id, method, value) {
    serviceAskers.get(id)?.[method](value);
    serviceAskers.delete(id);
}

const serviceNews = {
    changed: (id, text) => applyServices(text),
    reply: (id, text) => answerService(id, 'resolve', text),
    refused: (id, text) => answerService(id, 'reject', serviceErrors(text)),
    travel: (id, address) => { location.href === address ? location.reload() : location.assign(address); },
    post(id, detail, ...parcel) {
        const source = serviceWorkers.get(id) || null;
        const tell = () => arrive(source?.__line, serviceContainer, ...parcel, { source, origin: location.origin });
        isDeaf() ? heldMessages.push(tell) : tell();
    }
};
const serviceClasses = { ServiceWorker, ServiceWorkerRegistration, ServiceWorkerContainer, NavigationPreloadManager, SyncManager };
const serviceHooks = {
    service(kind, id, detail, ...parcel) { serviceNews[kind]?.(id, detail, ...parcel); }
};
