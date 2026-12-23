const filmFields = [
    'paused', 'ended', 'seeking', 'muted', 'failed', 'open', 'time', 'duration', 'width', 'height', 'ready', 'rate', 'volume', 'ahead'
];

const filmState = (node) => {
    const values = native.filmState(node.__id);

    return Object.fromEntries(filmFields.map((name, idx) => [name, values[idx]]));
};

class TimeRanges {
    constructor(list) { keep(this, '__list', list); }
    get length() { return this.__list.length; }
    start(idx) { return this.__list[idx][0]; }
    end(idx) { return this.__list[idx][1]; }
}

class MediaError {
    constructor(code) { Object.assign(this, { code, message: 'The media could not be played.' }); }
}

class TextTrackList extends EventTarget {
    get length() { return 0; }
    getTrackById() { return null; }
    [Symbol.iterator]() { return [][Symbol.iterator](); }
}

const mediaMethods = {
    canPlayType(kind) { return native.canPlay(String(kind)) ? (String(kind).includes('codecs') ? 'probably' : 'maybe') : ''; },
    load() { native.filmDo(this.__id, 'load', 0); },
    pause() { native.filmDo(this.__id, 'pause', 0); },
    addTextTrack(kind, label, language) { return Object.assign(new EventTarget(), { kind, label, language, mode: 'hidden', cues: [], addCue() {} }); },
    getVideoPlaybackQuality() { return { creationTime: performance.now(), droppedVideoFrames: 0, totalVideoFrames: 0 }; },

    play() {
        if(!native.filmDo(this.__id, 'play', 0)) {
            return Promise.reject(new DOMException('Sound needs a click on the page first.', 'NotAllowedError'));
        }

        const state = filmState(this);
        if(state.failed || !state.open && !this.currentSrc) {
            return Promise.reject(new DOMException('There is nothing that can be played.', 'NotSupportedError'));
        }

        if(state.ready > 2) {
            return Promise.resolve();
        }

        return new Promise((resolve, reject) => {
            const controller = new AbortController();
            const once = { signal: controller.signal };
            const finish = (settle, value) => () => {
                controller.abort();
                settle(value);
            };
            this.addEventListener('playing', finish(resolve), once);
            this.addEventListener('pause', finish(reject, new DOMException('Playing was stopped.', 'AbortError')), once);
            this.addEventListener('error', finish(reject, new DOMException('The media could not be played.', 'NotSupportedError')), once);
        });
    },

    setAttribute(name, value) {
        HTMLElement.prototype.setAttribute.call(this, name, value);
        const lower = String(name).toLowerCase();
        if(lower === 'src') {
            native.filmDo(this.__id, 'load', 0);
        }

        if(lower === 'loop') {
            native.filmDo(this.__id, 'loop', 1);
        }
    },

    removeAttribute(name) {
        HTMLElement.prototype.removeAttribute.call(this, name);
        if(['src', 'loop'].includes(String(name).toLowerCase())) {
            native.filmDo(this.__id, name === 'src' ? 'load' : 'loop', 0);
        }
    }
};

function seekableIn(state, node) {
    if(state.duration < Infinity) {
        return state.duration > 0 ? [[0, state.duration]] : [];
    }

    const live = pairs(native.filmRanges(node.__id));

    return live.length ? [[0, live.at(-1)[1]]] : [];
}

const mediaValues = {
    paused: [(state) => !!state.paused],
    ended: [(state) => !!state.ended],
    seeking: [(state) => !!state.seeking],
    duration: [(state) => state.duration],
    readyState: [(state) => state.ready],
    networkState: [(state, node) => state.failed ? 3 : state.open ? (state.ready < 4 ? 2 : 1) : 0],
    error: [(state) => state.failed ? new MediaError(4) : null],
    currentTime: [(state) => state.time, (value) => ['seek', +value]],
    volume: [(state) => state.volume, (value) => {
        if(!(value >= 0 && value <= 1)) {
            throw new DOMException('The volume must be between 0 and 1.', 'IndexSizeError');
        }

        return ['volume', +value];
    }],
    muted: [(state) => !!state.muted, (value) => ['mute', value ? 1 : 0]],
    playbackRate: [(state) => state.rate, (value) => ['rate', +value]],
    buffered: [(state, node) => new TimeRanges(pairs(native.filmRanges(node.__id)))],
    seekable: [(state, node) => new TimeRanges(seekableIn(state, node))],
    played: [(state) => new TimeRanges(state.time > 0 ? [[0, state.time]] : [])]
};

Object.assign(HTMLMediaElement.prototype, mediaMethods);
for(const [name, [read, write]] of Object.entries(mediaValues)) {
    const get = function() { return read(filmState(this), this); };
    const set = write && function(value) { native.filmDo(this.__id, ...write(value)); };
    Object.defineProperty(HTMLMediaElement.prototype, name, { get, set, configurable: true, enumerable: true });
}

for(const [name, code] of Object.entries({ HAVE_NOTHING: 0, HAVE_METADATA: 1, HAVE_CURRENT_DATA: 2, HAVE_FUTURE_DATA: 3, HAVE_ENOUGH_DATA: 4 })) {
    HTMLMediaElement[name] = code;
    HTMLMediaElement.prototype[name] = code;
}

reflect(HTMLMediaElement, { text: 'preload crossOrigin=crossorigin', flag: 'autoplay loop controls defaultMuted=muted', link: 'src' });
reflect(HTMLVideoElement, { flag: 'playsInline=playsinline disablePictureInPicture=disablepictureinpicture', link: 'poster' });
Object.defineProperty(HTMLMediaElement.prototype, 'currentSrc', {
    get() { return this.src || [...this.querySelectorAll('source')].map((node) => node.src).find(Boolean) || ''; }
});
Object.defineProperty(HTMLMediaElement.prototype, 'textTracks', { get() { return this.__tracks || keep(this, '__tracks', new TextTrackList()) || this.__tracks; } });
Object.defineProperty(HTMLMediaElement.prototype, 'defaultPlaybackRate', { value: 1, writable: true });
Object.defineProperty(HTMLMediaElement.prototype, 'preservesPitch', { value: false, writable: true });
for(const [name, key] of [['videoWidth', 'width'], ['videoHeight', 'height']]) {
    Object.defineProperty(HTMLVideoElement.prototype, name, { get() { return filmState(this)[key]; } });
}

for(const name of ['width', 'height']) {
    Object.defineProperty(HTMLVideoElement.prototype, name, {
        get() { return parseInt(this.getAttribute(name), 10) || 0; },
        set(value) { this.setAttribute(name, value); }
    });
}

function Audio(address) {
    const node = document.createElement('audio');
    node.preload = 'auto';
    if(address !== undefined) {
        node.src = address;
    }

    return node;
}

Audio.prototype = HTMLAudioElement.prototype;
