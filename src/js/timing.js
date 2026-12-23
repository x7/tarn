class PerformanceEntry {
    toJSON() { return { ...this }; }
}

class PerformanceMark extends PerformanceEntry {}
class PerformanceMeasure extends PerformanceEntry {}

class PerformanceResourceTiming extends PerformanceEntry {
    toJSON() { return { ...this }; }
}

class PerformanceNavigationTiming extends PerformanceResourceTiming {}

const timeline = [];
const timeWatchers = new Set();
const entryTypes = ['mark', 'measure', 'navigation', 'resource'];
const mostResources = 250;

function addEntry(kind, values) {
    const entry = Object.assign(new kind(), values);
    timeline.push(entry);
    if(timeline.length > 5000) {
        timeline.splice(0, 500);
    }

    timeWatchers.forEach((watcher) => watcher.hear(entry));

    return entry;
}

function resourceTimes(from, to) {
    const isServed = typeof serviceController !== 'undefined' && serviceController;

    return {
        startTime: from, duration: to - from, redirectStart: 0, redirectEnd: 0, workerStart: isServed ? from : 0, fetchStart: from,
        domainLookupStart: from, domainLookupEnd: from, connectStart: from, connectEnd: from, secureConnectionStart: 0,
        requestStart: from, responseStart: to, responseEnd: to
    };
}

function sizesOf(bytes, isShown) {
    const size = isShown ? bytes : 0;

    return { transferSize: isShown ? size + 300 : 0, encodedBodySize: size, decodedBodySize: size };
}

function noteLoad({ name, initiatorType, from, to, size, status, isShown }) {
    if(timeline.filter((entry) => entry.entryType === 'resource').length >= mostResources) {
        return;
    }

    addEntry(PerformanceResourceTiming, {
        name, entryType: 'resource', initiatorType, nextHopProtocol: '', deliveryType: '', ...resourceTimes(from, to), ...sizesOf(size, isShown),
        responseStatus: isShown ? status : 0
    });
}

function takeLoads() {
    for(const [name, initiatorType, from, to, size, status] of native.loads ? native.loads() : []) {
        noteLoad({ name, initiatorType, from, to, size, status, isShown: !isElsewhere(name) });
    }
}

function navigationEntry() {
    if(!native.arrival) {
        return [];
    }

    const [size, status] = native.arrival();
    const ends = { domInteractive: 1, domContentLoadedEventStart: 1, domContentLoadedEventEnd: 1, domComplete: 1, loadEventStart: 1, loadEventEnd: 1 };

    return [Object.assign(new PerformanceNavigationTiming(), {
        name: native.address(), entryType: 'navigation', initiatorType: 'navigation', nextHopProtocol: '', deliveryType: '', type: 'navigate', redirectCount: 0,
        unloadEventStart: 0, unloadEventEnd: 0, activationStart: 0, ...resourceTimes(0, 1), ...ends, duration: now(), ...sizesOf(size, true), responseStatus: status
    })];
}

function allEntries() {
    takeLoads();

    return [...navigationEntry(), ...timeline].sort((one, other) => one.startTime - other.startTime);
}

function dropEntries(type, name) {
    const kept = timeline.filter((entry) => entry.entryType !== type || name !== undefined && entry.name !== String(name));
    timeline.splice(0, timeline.length, ...kept);
}

function markTime(mark, fallback) {
    if(mark === undefined) {
        return fallback;
    }

    if(typeof mark === 'number') {
        return mark;
    }

    const found = timeline.findLast((entry) => entry.entryType === 'mark' && entry.name === String(mark));
    if(!found && typeof document !== 'undefined' && Object.hasOwn(performance.timing, mark)) {
        return performance.timing[mark] - performance.timing.navigationStart;
    }

    if(!found) {
        throw new DOMException(`The mark '${mark}' does not exist.`, 'SyntaxError');
    }

    return found.startTime;
}

class Performance extends EventTarget {
    constructor() {
        super();
        const same = ['navigationStart', 'fetchStart', 'domLoading', 'domInteractive', 'domContentLoadedEventStart', 'domContentLoadedEventEnd', 'domComplete', 'loadEventStart', 'loadEventEnd', 'responseStart', 'requestStart', 'responseEnd', 'domainLookupStart', 'domainLookupEnd', 'connectStart', 'connectEnd'];
        this.timeOrigin = Date.now() - now();
        this.timing = Object.fromEntries(same.map((name) => [name, started]));
        this.navigation = { type: 0, redirectCount: 0 };
    }

    now() { return now(); }
    mark(name, { startTime = now(), detail = null } = {}) { return addEntry(PerformanceMark, { name: String(name), entryType: 'mark', startTime, duration: 0, detail }); }

    measure(name, start, end) {
        const plan = typeof start === 'object' && start ? start : { start, end };
        const until = plan.end === undefined && plan.duration !== undefined ? markTime(plan.start, 0) + plan.duration : markTime(plan.end, now());
        const from = plan.start === undefined && plan.duration !== undefined ? until - plan.duration : markTime(plan.start, 0);

        return addEntry(PerformanceMeasure, { name: String(name), entryType: 'measure', startTime: from, duration: until - from, detail: plan.detail ?? null });
    }

    clearMarks(name) { dropEntries('mark', name); }
    clearMeasures(name) { dropEntries('measure', name); }
    clearResourceTimings() { takeLoads(); dropEntries('resource'); }
    setResourceTimingBufferSize() {}
    getEntries() { return allEntries(); }
    getEntriesByType(type) { return allEntries().filter((entry) => entry.entryType === type); }
    getEntriesByName(name, type) { return allEntries().filter((entry) => entry.name === String(name) && (type === undefined || entry.entryType === type)); }
    toJSON() { return { timeOrigin: this.timeOrigin, timing: this.timing, navigation: this.navigation }; }
}

const performance = new Performance();

class PerformanceObserverEntryList {
    constructor(list) { keep(this, '__list', list); }

    getEntries() { return [...this.__list]; }
    getEntriesByType(type) { return this.__list.filter((entry) => entry.entryType === type); }
    getEntriesByName(name, type) { return this.__list.filter((entry) => entry.name === name && (type === undefined || entry.entryType === type)); }
}

class PerformanceObserver {
    constructor(callback) {
        keep(this, '__callback', callback);
        keep(this, '__types', new Set());
        keep(this, '__waiting', []);
    }

    observe({ entryTypes: types, type, buffered = false } = {}) {
        const wanted = (types || [type]).filter((name) => entryTypes.includes(name));
        if(!wanted.length) {
            return;
        }

        if(types) {
            this.__types.clear();
        }

        wanted.forEach((name) => this.__types.add(name));
        timeWatchers.add(this);
        if(buffered && type) {
            performance.getEntriesByType(type).forEach((entry) => this.hear(entry));
        }
    }

    hear(entry) {
        if(!this.__types.has(entry.entryType)) {
            return;
        }

        this.__waiting.push(entry);
        if(this.__waiting.length === 1) {
            setTimeout(() => this.tell(), 0);
        }
    }

    tell() {
        const list = this.takeRecords();
        if(list.length) {
            this.__callback.call(this, new PerformanceObserverEntryList(list), this, { droppedEntriesCount: 0 });
        }
    }

    disconnect() {
        timeWatchers.delete(this);
        this.__types.clear();
        this.__waiting.length = 0;
    }

    takeRecords() { return this.__waiting.splice(0); }
    static get supportedEntryTypes() { return Object.freeze([...entryTypes]); }
}

const timingClasses = { Performance, PerformanceEntry, PerformanceMark, PerformanceMeasure, PerformanceResourceTiming, PerformanceNavigationTiming, PerformanceObserverEntryList };
