const CACHE_ROOM = '\u0000caches';
const whenDone = (request) => new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
});
let cacheRoom = null;

function openCacheRoom() {
    if(cacheRoom) {
        return cacheRoom;
    }

    const request = indexedDB.open(CACHE_ROOM, 1);
    request.onupgradeneeded = () => {
        const db = request.result;
        db.createObjectStore('caches', { autoIncrement: true }).createIndex('name', 'name', { unique: true });
        db.createObjectStore('bodies');
        const entries = db.createObjectStore('entries', { autoIncrement: true });
        entries.createIndex('cache', 'cache');
        entries.createIndex('url', ['cache', 'url']);
        entries.createIndex('bare', ['cache', 'bare']);
    };
    cacheRoom = whenDone(request);

    return cacheRoom;
}

const cacheStores = async (mode = 'readonly') => {
    const deal = (await openCacheRoom()).transaction(['caches', 'entries', 'bodies'], mode);

    return Object.fromEntries(['caches', 'entries', 'bodies'].map((name) => [name, deal.objectStore(name)]));
};
const withoutPart = (address, mark) => address.split(mark)[0];

function cacheKey(source) {
    const request = isA(source, Request) ? source : new Request(source);
    const url = withoutPart(request.url, '#');

    return { request, url, bare: withoutPart(url, '?') };
}

function fitsVary(entry, request, options) {
    return !!options.ignoreVary || entry.vary.every(([name, value]) => request.headers.get(name) === value);
}

async function findCached(cache, source, options = {}) {
    const asked = source === undefined ? null : cacheKey(source);
    const { entries } = await cacheStores();
    const read = async (index, key) => {
        const place = entries.index(index);
        const [keys, values] = await Promise.all([whenDone(place.getAllKeys(key)), whenDone(place.getAll(key))]);

        return values.map((value, at) => ({ ...value, id: keys[at] })).sort((one, other) => one.id - other.id);
    };
    if(!asked) {
        return read('cache', cache);
    }

    const { request, url, bare } = asked;
    if(request.method !== 'GET' && !options.ignoreMethod) {
        return [];
    }

    const found = await (options.ignoreSearch ? read('bare', [cache, bare]) : read('url', [cache, url]));

    return found.filter((entry) => fitsVary(entry, request, options));
}

async function cachedResponse(entry) {
    if(entry.type === 'opaque') {
        return opaqueResponse(entry.from);
    }

    const { bodies } = await cacheStores();
    const bytes = await whenDone(bodies.get(entry.id));

    return new Response(bytes ?? null, { status: entry.status, statusText: entry.statusText, headers: entry.headers, url: entry.from, type: entry.type, redirected: entry.redirected });
}

async function dropCached(entries) {
    const stores = await cacheStores('readwrite');
    await Promise.all(entries.flatMap(({ id }) => [whenDone(stores.entries.delete(id)), whenDone(stores.bodies.delete(id))]));
}

const variesBy = (response) => (response.headers.get('vary') || '').split(',').map((name) => name.trim().toLowerCase()).filter(Boolean);
const needsName = () => { throw new TypeError('An argument is missing.'); };

class Cache {
    async match(request, options) {
        const [entry] = await findCached(this.__id, request, options);

        return entry && cachedResponse(entry);
    }

    async matchAll(request, options) {
        return Promise.all((await findCached(this.__id, request, options)).map(cachedResponse));
    }

    add(request) { return this.addAll([request]); }

    async addAll(sources) {
        const answers = await Promise.all(sources.map(async (source) => {
            const request = new Request(source);
            const response = await fetch(request);
            if(!response.ok && response.type !== 'opaque' || response.status === 206) {
                throw new TypeError('Request failed');
            }

            return [request, response];
        }));
        const isTwin = ([one, answer], [other]) => one.url === other.url && variesBy(answer).every((name) => one.headers.get(name) === other.headers.get(name));
        if(answers.some((pair, idx) => answers.slice(0, idx).some((earlier) => isTwin(pair, earlier)))) {
            throw new DOMException('The same request was added twice.', 'InvalidStateError');
        }

        await Promise.all(answers.map(([request, response]) => this.put(request, response)));
    }

    async put(source, response) {
        const { request, url, bare } = cacheKey(source);
        const vary = variesBy(response);
        if(!/^https?:/.test(url) || request.method !== 'GET' || response.status === 206 || vary.includes('*')) {
            throw new TypeError('This request or response cannot be cached.');
        }

        if(response.bodyUsed) {
            throw new TypeError('The response body has already been used.');
        }

        const isOpaque = response.type === 'opaque';
        const bytes = isOpaque || response.body === null ? null : new Uint8Array(await response.arrayBuffer());
        const entry = {
            cache: this.__id, url, bare, full: request.url, vary: vary.map((name) => [name, request.headers.get(name)]), status: response.status, statusText: response.statusText,
            headers: [...response.headers], type: response.type, from: response.__from || response.url, sent: [...request.headers]
        };
        const old = await findCached(this.__id, request);
        const stores = await cacheStores('readwrite');
        old.forEach(({ id }) => { stores.entries.delete(id); stores.bodies.delete(id); });
        const id = await whenDone(stores.entries.add(entry));
        await (bytes && whenDone(stores.bodies.put(bytes, id)));
    }

    async delete(request = needsName(), options) {
        const found = await findCached(this.__id, request, options);
        await dropCached(found);

        return found.length > 0;
    }

    async keys(request, options) {
        return (await findCached(this.__id, request, options)).map(({ full, sent }) => new Request(full, { headers: sent }));
    }
}

const cacheNamed = (id) => Object.create(Cache.prototype, { __id: { value: id } });

class CacheStorage {
    async open(name = needsName()) {
        const { caches: names } = await cacheStores('readwrite');
        const known = await whenDone(names.index('name').getKey(String(name)));

        return cacheNamed(known ?? await whenDone(names.add({ name: String(name) })));
    }

    async has(name) { return (await this.keys()).includes(String(name)); }

    async keys() {
        const { caches: names } = await cacheStores();

        return (await whenDone(names.getAll())).map(({ name }) => name);
    }

    async delete(name) {
        const { caches: names } = await cacheStores();
        const id = await whenDone(names.index('name').getKey(String(name)));
        if(id === undefined) {
            return false;
        }

        await dropCached(await findCached(id));
        await whenDone((await cacheStores('readwrite')).caches.delete(id));

        return true;
    }

    async match(request, options = {}) {
        const names = options.cacheName === undefined ? await this.keys() : [options.cacheName];
        for(const name of names) {
            const found = await this.has(name) && await (await this.open(name)).match(request, options);
            if(found) {
                return found;
            }
        }
    }
}

const cacheClasses = { Cache, CacheStorage };
