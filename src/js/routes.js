const routeLimits = { depth: 10, count: 1024 };
const routeSources = ['network', 'cache', 'fetch-event', 'race-network-and-fetch-handler'];
const routeWords = {
    requestMode: ['same-origin', 'no-cors', 'cors', 'navigate'],
    requestDestination: ['', 'audio', 'audioworklet', 'document', 'embed', 'font', 'frame', 'iframe', 'image', 'json', 'manifest', 'object', 'paintworklet', 'report', 'script', 'sharedworker', 'style', 'track', 'video', 'worker', 'xslt'],
    runningStatus: ['running', 'not-running']
};

function packPattern(given) {
    const pattern = isA(given, URLPattern) ? given : typeof given === 'object' ? new URLPattern({ baseURL: native.address(), ...given }) : new URLPattern(String(given), native.address());
    if(pattern.hasRegExpGroups) {
        throw new TypeError('A route\'s address can\'t use regular expressions.');
    }

    return { parts: Object.fromEntries(patternParts.map((name) => [name, pattern[name]])), ignoreCase: pattern.__ignoresCase };
}

function packMethod(given) {
    const method = String(given);
    if(!/^[!#$%&'*+.^_`|~\w-]+$/.test(method) || /^(connect|trace|track)$/i.test(method)) {
        throw new TypeError('A route can\'t use this method.');
    }

    return /^(delete|get|head|options|post|put)$/i.test(method) ? method.toUpperCase() : method;
}

function packWord(kind, given) {
    if(!routeWords[kind].includes(given)) {
        throw new TypeError(`A route can't use this ${kind}.`);
    }

    return given;
}

function packCondition(given, depth, tally) {
    tally.count += 1;
    if(depth > routeLimits.depth || tally.count > routeLimits.count) {
        throw new TypeError('The routes have too many conditions.');
    }

    const { or, not, urlPattern, requestMethod } = given;
    const words = Object.keys(routeWords).filter((kind) => given[kind] !== undefined);
    const count = words.length + (urlPattern !== undefined) + (requestMethod !== undefined);
    const nested = (or !== undefined) + (not !== undefined);
    if(nested + (count > 0) !== 1) {
        throw new TypeError('A route needs one kind of condition.');
    }

    if(or) {
        return { or: [...or].map((item) => packCondition(item, depth + 1, tally)) };
    }

    if(not) {
        return { not: packCondition(not, depth + 1, tally) };
    }

    const packed = Object.fromEntries(words.map((kind) => [kind, packWord(kind, given[kind])]));

    return Object.assign(packed, urlPattern !== undefined && { urlPattern: packPattern(urlPattern) }, requestMethod !== undefined && { requestMethod: packMethod(requestMethod) });
}

function packRoute({ condition, source } = {}, tally) {
    const isKnown = typeof source === 'object' ? source?.cacheName !== undefined : routeSources.includes(source);
    if(!condition || !isKnown) {
        throw new TypeError('A route needs a condition and a source.');
    }

    if(!isHeard('fetch') && ['fetch-event', 'race-network-and-fetch-handler'].includes(source)) {
        throw new TypeError('This route needs a fetch handler.');
    }

    return { condition: packCondition(condition, 1, tally), source: typeof source === 'object' ? { cacheName: String(source.cacheName) } : source };
}

const madePatterns = new WeakMap();

function fitsPattern(packed, url) {
    if(!madePatterns.has(packed)) {
        madePatterns.set(packed, new URLPattern(packed.parts, { ignoreCase: packed.ignoreCase }));
    }

    return madePatterns.get(packed).test(url);
}

function fitsRoute(condition, plan) {
    const { or, not, urlPattern, requestMethod, requestMode, requestDestination, runningStatus } = condition;
    if(or) {
        return or.some((item) => fitsRoute(item, plan));
    }

    if(not) {
        return !fitsRoute(not, plan);
    }

    return (requestMethod ?? plan.method) === plan.method && (requestMode ?? plan.mode) === plan.mode
        && (requestDestination ?? plan.destination) === plan.destination
        && (runningStatus === undefined || runningStatus === (plan.isRunning ? 'running' : 'not-running'))
        && (!urlPattern || fitsPattern(urlPattern, plan.url));
}

let routes = isService && ownStart.routes ? JSON.parse(ownStart.routes) : [];

async function addRoutes(given) {
    const tally = { count: 0 };
    const added = (Array.isArray(given) ? given : [given]).map((rule) => packRoute(rule, tally));
    if(routes.length + added.length > routeLimits.count) {
        throw new TypeError('There are too many routes.');
    }

    routes = [...routes, ...added];
    native.serviceRoutes(JSON.stringify(routes));
}

const routeSourceFor = (plan) => routes.find(({ condition }) => fitsRoute(condition, plan))?.source ?? 'fetch-event';

async function answerFromCache(id, source, request) {
    const found = await caches.match(request, source.cacheName === undefined ? {} : { cacheName: source.cacheName }).catch(() => undefined);
    if(!found) {
        native.servicePass(id, null);
        return;
    }

    await sendAnswer(id, found, request);
}

function raceNetwork(request) {
    const fromNetwork = fetch(new Request(request, { mode: request.mode === 'navigate' ? 'same-origin' : request.mode }));

    return fromNetwork.then((response) => response.ok ? response : Promise.reject(new TypeError('The network had no good answer.')));
}
