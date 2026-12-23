const streams = new Map();
const sayLater = (target, ...kinds) => setTimeout(() => kinds.forEach((kind) => target.dispatchEvent(new Event(kind))), 0);

function requireThat(isFine, words, name = 'InvalidStateError') {
    if(!isFine) {
        throw new DOMException(words, name);
    }
}

class SourceBufferList extends EventTarget {
    constructor() {
        super();
        keep(this, '__list', []);
    }

    get length() { return this.__list.length; }
    [Symbol.iterator]() { return this.__list[Symbol.iterator](); }

    __change(kind, change) {
        change(this.__list);
        this.__list.forEach((entry, idx) => { this[idx] = entry; });
        delete this[this.__list.length];
        sayLater(this, kind);
    }
}

class SourceBuffer extends EventTarget {
    constructor(source, id) {
        super();
        keep(this, '__source', source);
        keep(this, '__shelf', id);
        keep(this, '__state', { mode: 'segments', offset: 0, from: 0, until: Infinity, updating: false, turn: 0 });
        this.audioTracks = [];
        this.videoTracks = [];
        this.textTracks = [];
    }

    get updating() { return this.__state.updating; }
    get buffered() { return new TimeRanges(pairs(native.shelfRanges(this.__ready()))); }
    get mode() { return this.__state.mode; }
    set mode(value) {
        this.__idle();
        this.__state.mode = value === 'sequence' ? 'sequence' : 'segments';
        native.resetShelf(this.__shelf, false);
    }

    get timestampOffset() { return this.__state.offset; }
    set timestampOffset(value) {
        this.__idle();
        this.__state.offset = +value;
    }

    get appendWindowStart() { return this.__state.from; }
    set appendWindowStart(value) {
        this.__idle();
        this.__state.from = +value;
    }

    get appendWindowEnd() { return this.__state.until; }
    set appendWindowEnd(value) {
        this.__idle();
        this.__state.until = +value;
    }

    __ready() {
        requireThat(this.__shelf && this.__source, 'This buffer was removed.');

        return this.__shelf;
    }

    __idle() {
        this.__ready();
        requireThat(!this.__state.updating, 'The buffer is still being updated.');
        this.__source.__reopen();
    }

    __work(run) {
        const state = this.__state;
        const turn = ++state.turn;
        state.updating = true;
        setTimeout(() => {
            if(state.turn !== turn || !this.__shelf) {
                return;
            }

            this.dispatchEvent(new Event('updatestart'));
            const isFine = run();
            state.updating = false;
            this.dispatchEvent(new Event(isFine ? 'update' : 'error'));
            this.dispatchEvent(new Event('updateend'));
            if(!isFine && this.__source) {
                this.__source.endOfStream('decode');
            }
        }, 0);
    }

    appendBuffer(data) {
        this.__idle();
        const bytes = bytesOf(data).slice();
        requireThat(native.makeRoom(this.__shelf, bytes.length), 'The buffer is full.', 'QuotaExceededError');
        this.__work(() => {
            const { offset, from, until, mode } = this.__state;
            const moved = native.feedShelf(this.__shelf, bytes, offset, from, until, mode === 'sequence');
            if(moved === undefined || moved === null) {
                return false;
            }

            this.__state.offset = moved;
            this.__source?.__noteLength();

            return true;
        });
    }

    remove(start, end) {
        this.__idle();
        if(!(start >= 0) || !(end > start)) {
            throw new TypeError('There is nothing between these times.');
        }

        this.__work(() => {
            native.cutShelf(this.__shelf, +start, +end);

            return true;
        });
    }

    abort() {
        this.__ready();
        requireThat(this.__source.readyState === 'open', 'The stream is not open.');
        if(this.__state.updating) {
            this.__state.turn++;
            this.__state.updating = false;
            sayLater(this, 'abort', 'updateend');
        }

        native.resetShelf(this.__shelf, false);
        Object.assign(this.__state, { from: 0, until: Infinity });
    }

    changeType(kind) {
        this.__idle();
        requireThat(native.canStream(String(kind)), 'This format can\'t be streamed.', 'NotSupportedError');
        native.resetShelf(this.__shelf, true);
    }
}

class MediaSource extends EventTarget {
    static canConstructInDedicatedWorker = false;
    static isTypeSupported(kind) { return native.canStream(String(kind)); }

    constructor() {
        super();
        keep(this, '__state', { ready: 'closed', id: 0, length: NaN });
        this.sourceBuffers = new SourceBufferList();
        this.activeSourceBuffers = this.sourceBuffers;
    }

    get readyState() { return this.__state.ready; }
    get duration() { return this.__state.ready === 'closed' ? NaN : native.streamLength(this.__state.id); }
    set duration(value) {
        const length = +value;
        if(!(length >= 0)) {
            throw new TypeError('A duration can\'t be negative.');
        }

        requireThat(this.__state.ready === 'open' && ![...this.sourceBuffers].some((one) => one.updating), 'The stream is busy.');
        const known = this.__end();
        this.__setLength(Math.max(length, known));
    }

    __end() {
        return Math.max(0, ...[...this.sourceBuffers].map((one) => pairs(native.shelfRanges(one.__shelf)).at(-1)?.[1] || 0));
    }

    __setLength(length) {
        if(length !== native.streamLength(this.__state.id)) {
            native.setStreamLength(this.__state.id, length);
        }
    }

    __noteLength() {
        const last = this.__end();
        const length = native.streamLength(this.__state.id);
        if(length < last) {
            this.__setLength(last);
        }
    }

    __reopen() {
        if(this.__state.ready === 'ended') {
            this.__state.ready = 'open';
            native.finishStream(this.__state.id, false);
            sayLater(this, 'sourceopen');
        }
    }

    __address() {
        const state = this.__state;
        if(!state.id) {
            state.address = 'blob:' + location.origin + '/' + crypto.randomUUID();
            state.id = native.openStream(state.address);
            streams.set(state.id, this);
        }

        return state.address;
    }

    addSourceBuffer(kind) {
        requireThat(native.canStream(String(kind)), 'This format can\'t be streamed.', 'NotSupportedError');
        requireThat(this.__state.ready === 'open', 'The stream is not open.');
        requireThat(this.sourceBuffers.length < 4, 'There are too many buffers.', 'QuotaExceededError');
        const buffer = new SourceBuffer(this, native.addShelf(this.__state.id, String(kind).trim().toLowerCase().startsWith('video')));
        this.sourceBuffers.__change('addsourcebuffer', (list) => list.push(buffer));

        return buffer;
    }

    removeSourceBuffer(buffer) {
        const at = [...this.sourceBuffers].indexOf(buffer);
        requireThat(at >= 0, 'This buffer isn\'t part of the stream.', 'NotFoundError');
        native.dropShelf(buffer.__shelf);
        buffer.__state.turn++;
        buffer.__state.updating = false;
        buffer.__shelf = 0;
        buffer.__source = null;
        this.sourceBuffers.__change('removesourcebuffer', (list) => list.splice(at, 1));
    }

    endOfStream(reason) {
        requireThat(this.__state.ready === 'open' && ![...this.sourceBuffers].some((one) => one.updating), 'The stream is busy.');
        this.__state.ready = 'ended';
        sayLater(this, 'sourceended');
        if(!reason) {
            const last = this.__end();
            this.__setLength(last);
        }

        native.finishStream(this.__state.id, true);
    }

    __forget() {
        streams.delete(this.__state.id);
        native.forgetStream(this.__state.id);
        this.__state.id = 0;
    }

    __revoke() {
        this.__state.isRevoked = true;
        if(this.__state.ready === 'closed') {
            this.__forget();
        }
    }

    setLiveSeekableRange(start, end) { this.__state.live = [+start, +end]; }
    clearLiveSeekableRange() { this.__state.live = null; }

    __moved(isOpen) {
        this.__state.ready = isOpen ? 'open' : 'closed';
        if(!isOpen) {
            [...this.sourceBuffers].forEach((buffer) => {
                buffer.__state.turn++;
                buffer.__shelf = 0;
                buffer.__source = null;
            });
            this.sourceBuffers.__change('removesourcebuffer', (list) => list.splice(0));
        }

        if(!isOpen && this.__state.isRevoked) {
            this.__forget();
        }

        this.dispatchEvent(new Event(isOpen ? 'sourceopen' : 'sourceclose'));
    }
}

function describePlaying({ type, video, audio, keySystemConfiguration }) {
    const test = type === 'media-source' ? native.canStream : native.canPlay;
    const supported = !keySystemConfiguration && [video, audio].filter(Boolean).every((one) => test(String(one.contentType)));
    const smooth = supported && !(video?.width * video?.height > 1920 * 1088);

    return { supported, smooth, powerEfficient: false };
}

function pairs(flat) {
    return Array.from({ length: flat.length / 2 }, (_, idx) => [flat[idx * 2], flat[idx * 2 + 1]]);
}

for(const [type, names] of [
    [MediaSource, ['sourceopen', 'sourceended', 'sourceclose']],
    [SourceBuffer, ['updatestart', 'update', 'updateend', 'error', 'abort']],
    [SourceBufferList, ['addsourcebuffer', 'removesourcebuffer']]
]) {
    handlerProperties(type.prototype, names);
}

const streamHooks = {
    streamMoved(id, isOpen) { streams.get(id)?.__moved(isOpen); }
};

const [makeAddress, dropAddress] = [URL.createObjectURL, URL.revokeObjectURL];
URL.createObjectURL = (source) => isA(source, MediaSource) ? source.__address() : makeAddress(source);
URL.revokeObjectURL = (address) => {
    const known = [...streams.values()].find((source) => source.__state.address === String(address));
    if(known && !known.__state.isRevoked) {
        setTimeout(() => known.__revoke(), 0);
    }

    dropAddress(address);
};
Object.defineProperty(HTMLMediaElement.prototype, 'srcObject', {
    get() { return this.__source || null; },
    set(value) {
        keep(this, '__source', value);
        if(value) {
            this.src = URL.createObjectURL(value);
            return;
        }

        this.removeAttribute('src');
    }
});
