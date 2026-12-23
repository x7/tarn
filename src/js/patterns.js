const patternParts = ['protocol', 'username', 'password', 'hostname', 'port', 'pathname', 'search', 'hash'];
const usualPorts = { http: '80', https: '443', ws: '80', wss: '443', ftp: '21' };
const patternStyles = { pathname: ['[^\\/]+?', '/'], hostname: ['[^.]+?', ''] };
const escapeRegex = (text) => text.replace(/[.+*?^${}()[\]|/\\]/g, '\\$&');

function closingAt(text, start) {
    let depth = 0;
    for(let at = start; at < text.length; at++) {
        if(text[at] === '\\') {
            at++;
            continue;
        }

        depth += { '(': 1, ')': -1 }[text[at]] || 0;
        if(!depth) {
            return at;
        }
    }

    throw new TypeError('The pattern has an open group.');
}

class PatternReader {
    constructor(text, [segment, prefix]) {
        Object.assign(this, { text, segment, prefix, at: 0, names: [], source: '', plain: '', count: 0, hasRegex: false });
    }

    readName() {
        const [, name = ''] = this.text.slice(this.at).match(/^:([\p{ID_Start}$_][\p{ID_Continue}$\u200c\u200d]*)/u) || [];
        this.at += name ? name.length + 1 : 0;

        return name;
    }

    readRegex() {
        if(this.text[this.at] !== '(') {
            return '';
        }

        const end = closingAt(this.text, this.at);
        const body = this.text.slice(this.at + 1, end);
        if(!body || /^\?|[^\x00-\x7f]/.test(body) || /(^|[^\\])\((?!\?)/.test(body)) {
            throw new TypeError('The pattern has a group that isn\'t allowed.');
        }

        this.at = end + 1;
        this.hasRegex = true;

        return body;
    }

    readMatcher() {
        const name = this.readName();
        const body = this.readRegex();
        const isStar = !name && !body && this.text[this.at] === '*';
        this.at += isStar;
        if(!name && !body && !isStar) {
            return null;
        }

        const key = name || String(this.count++);
        if(this.names.includes(key)) {
            throw new TypeError('The pattern uses a name twice.');
        }

        this.names.push(key);

        return isStar ? '.*' : body || this.segment;
    }

    readModifier() {
        const mark = this.text[this.at];
        if(!mark || !'?+*'.includes(mark)) {
            return '';
        }

        this.at += 1;

        return mark;
    }

    readPlain(ends) {
        let plain = '';
        while(this.at < this.text.length && !ends.test(this.text.slice(this.at))) {
            this.at += this.text[this.at] === '\\';
            if(this.at >= this.text.length) {
                throw new TypeError('The pattern ends with a backslash.');
            }

            plain += this.text[this.at++];
        }

        return plain;
    }

    addGroup(before, matcher, after, mark) {
        const [head, tail] = [escapeRegex(before), escapeRegex(after)];
        if(matcher === null) {
            this.source += mark ? `(?:${head})${mark}` : head;
            return;
        }

        if(!mark || mark === '?') {
            this.source += mark && !head && !tail ? `(${matcher})?` : mark ? `(?:${head}(${matcher})${tail})?` : `${head}(${matcher})${tail}`;
            return;
        }

        const repeated = head || tail ? `(?:${head}((?:${matcher})(?:${tail}${head}(?:${matcher}))*)${tail})` : `((?:${matcher})${mark})`;
        this.source += head || tail ? repeated + (mark === '*' ? '?' : '') : repeated;
    }

    readBraces() {
        this.at += 1;
        const inner = /^(\}|:[\p{ID_Start}$_]|\(|\*)/u;
        const before = this.readPlain(inner);
        const matcher = this.readMatcher();
        const after = this.readPlain(/^[{}(*]/);
        if(this.text[this.at] !== '}') {
            throw new TypeError('The pattern has an open group.');
        }

        this.at += 1;
        this.addGroup(before + (matcher === null ? after : ''), matcher, matcher === null ? '' : after, this.readModifier());
    }

    read() {
        while(this.at < this.text.length) {
            const plain = this.readPlain(/^(\{|\}|:[\p{ID_Start}$_]|\(|\*)/u);
            if(this.text[this.at] === '{') {
                this.source += escapeRegex(plain);
                this.readBraces();
                continue;
            }

            const matcher = this.readMatcher();
            if(matcher === null) {
                if(this.at < this.text.length) {
                    throw new TypeError('The pattern has a stray bracket.');
                }

                this.source += escapeRegex(plain);
                continue;
            }

            const mark = this.readModifier();
            const own = this.prefix && plain.endsWith(this.prefix) ? this.prefix : '';
            this.source += escapeRegex(plain.slice(0, plain.length - own.length));
            this.addGroup(own, matcher, '', mark);
        }

        return this;
    }
}

function splitPattern(text) {
    const found = {};
    let depth = 0;
    let part = /^[^/?#]*?(\\:|:(\/\/|(?![\p{ID_Start}$_/])))/u.test(text.replace(/(\{[^}]*\}|\([^)]*\)|\*)[?+]?/g, 'x')) ? 'protocol' : text[0] === '?' ? 'search' : text[0] === '#' ? 'hash' : 'pathname';
    let from = part === 'search' || part === 'hash' ? 1 : 0;
    const move = (next, at, size) => {
        found[part] = text.slice(from, at);
        [part, from] = [next, at + size];
    };
    const isFree = (at) => !/(:[\p{ID_Start}$_][\p{ID_Continue}$]*|[*)}])$/u.test(text.slice(0, at));
    for(let at = from; at < text.length; at++) {
        const ch = text[at];
        if(ch === '\\' && !(part === 'protocol' && text[at + 1] === ':')) {
            at++;
            continue;
        }

        depth += { '{': 1, '(': 1, '}': -1, ')': -1 }[ch] || 0;
        if(depth || ch === '}' || ch === ')') {
            continue;
        }

        if(part === 'protocol' && (ch === ':' || ch === '\\')) {
            const colon = text.indexOf(':', at) - at + 1;
            const isWeb = text.startsWith('//', at + colon);
            move(isWeb ? 'hostname' : 'pathname', at, isWeb ? colon + 2 : colon);
            at = from - 1;
            continue;
        }

        if(part === 'hostname' && ch === '@') {
            const [username, password] = text.slice(from, at).split(/:(?![\p{ID_Start}$_])/u);
            Object.assign(found, password === undefined ? { username } : { username, password });
            from = at + 1;
            continue;
        }

        if(part === 'hostname' && ch === ':' && /^:(\d|\*|\(|\{)/.test(text.slice(at))) {
            move('port', at, 1);
            continue;
        }

        if('hostname port'.includes(part) && ch === '/') {
            move('pathname', at, 0);
            continue;
        }

        if(ch === '?' && !'search hash'.includes(part) && isFree(at)) {
            move('search', at, 1);
            continue;
        }

        if(ch === '#' && part !== 'hash') {
            move('hash', at, 1);
        }
    }

    found[part] = text.slice(from);
    if(found.protocol !== undefined) {
        found.hostname ??= '';
        found.port ??= '';
    }

    if(found.hash !== undefined && found.pathname !== undefined) {
        found.search ??= '';
    }

    return found;
}

function withBase(given, base, isPattern) {
    if(base === undefined) {
        return given;
    }

    const url = new URL(base);
    const plain = (text) => isPattern ? text.replace(/[+*?:{}()\\]/g, '\\$&') : text;
    const first = patternParts.findIndex((name) => given[name] !== undefined && name !== 'username' && name !== 'password');
    const start = first < 0 ? patternParts.length - 1 : first;
    const merged = { ...given };
    for(const name of patternParts.slice(0, start).filter((name) => name !== 'username' && name !== 'password')) {
        merged[name] = plain(urlPart(url, name));
    }

    if(merged.pathname !== undefined && given.pathname !== undefined && !/^(\/|\{\/|\\\/|\*)/.test(merged.pathname) && url.pathname.startsWith('/')) {
        merged.pathname = plain(url.pathname.slice(0, url.pathname.lastIndexOf('/') + 1)) + merged.pathname;
    }

    return merged;
}

const urlPart = (url, name) => name === 'protocol' ? url.protocol.slice(0, -1) : name === 'search' || name === 'hash' ? url[name].slice(1) : url[name];
const trims = { protocol: /:$/, search: /^\?/, hash: /^#/ };
const cleanPart = (name, text) => trims[name] ? text.replace(trims[name], '') : text;
const encodePattern = (text) => text.replace(/[^\x00-\x7f]+/g, encodeURIComponent);

function patternInput(input, base) {
    if(typeof input !== 'object') {
        const url = new URL(String(input), base);

        return Object.fromEntries(patternParts.map((name) => [name, urlPart(url, name)]));
    }

    const { baseURL, ...given } = input;
    const known = patternParts.filter((name) => given[name] !== undefined).map((name) => [name, cleanPart(name, String(given[name]))]);
    const whole = withBase(Object.fromEntries(known), baseURL, false);
    if(usualPorts[whole.protocol] === whole.port) {
        whole.port = '';
    }

    return Object.fromEntries(patternParts.map((name) => [name, whole[name] ?? '']));
}

class URLPattern {
    constructor(input = {}, base, options) {
        const isText = typeof input !== 'object';
        const { ignoreCase = false } = (typeof base === 'object' ? base : options) || {};
        const root = typeof base === 'object' ? undefined : base;
        if(!isText && root !== undefined) {
            throw new TypeError('A pattern made of parts can\'t have a base address.');
        }

        const { baseURL = root, ...given } = isText ? splitPattern(String(input)) : input;
        if(isText && given.protocol === undefined && baseURL === undefined) {
            throw new TypeError('This pattern needs a base address.');
        }

        const whole = withBase(given, baseURL, true);
        keep(this, '__readers', {});
        keep(this, '__ignoresCase', ignoreCase);
        for(const name of patternParts) {
            this.addPart(name, whole[name] === undefined ? '*' : cleanPart(name, String(whole[name])), whole.protocol, ignoreCase);
        }
    }

    addPart(name, text, protocol, ignoreCase) {
        const isUsual = name === 'port' && usualPorts[protocol] === text;
        const shown = isUsual ? '' : 'protocol hostname'.includes(name) ? text : encodePattern(text);
        const { source, names, hasRegex } = new PatternReader(shown, patternStyles[name] || ['.+?', '']).read();
        this.__readers[name] = { names, hasRegex, shown, regex: new RegExp(`^(?:${source})$`, ignoreCase ? 'vi' : 'v') };
    }

    get hasRegExpGroups() { return patternParts.some((name) => this.__readers[name].hasRegex); }
    test(input = {}, base) { return this.exec(input, base) !== null; }

    exec(input = {}, base) {
        if(typeof input === 'object' && base !== undefined) {
            throw new TypeError('An address made of parts can\'t have a base address.');
        }

        let given;
        try {
            given = patternInput(input, base);
        } catch {
            return null;
        }

        const result = { inputs: base === undefined ? [input] : [input, base] };
        for(const name of patternParts) {
            const { regex, names } = this.__readers[name];
            const found = regex.exec(given[name]);
            if(!found) {
                return null;
            }

            result[name] = { groups: Object.fromEntries(names.map((key, at) => [key, found[at + 1]])), input: given[name] };
        }

        return result;
    }
}

for(const name of patternParts) {
    Object.defineProperty(URLPattern.prototype, name, { get() { return this.__readers[name].shown; }, enumerable: true, configurable: true });
}
