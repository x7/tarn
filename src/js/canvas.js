const canvasOps = Object.fromEntries(native.canvasOps().map((name, idx) => [name, idx]));
const canvasStyles = { fillStyle: 0, strokeStyle: 1, shadowColor: 2 };

const canvasDefaults = {
    fillStyle: '#000000', strokeStyle: '#000000', shadowColor: 'rgba(0, 0, 0, 0)', font: '10px sans-serif', textAlign: 'start',
    textBaseline: 'alphabetic', direction: 'ltr', lineCap: 'butt', lineJoin: 'miter', lineWidth: 1, miterLimit: 10,
    globalAlpha: 1, lineDashOffset: 0, shadowBlur: 0, shadowOffsetX: 0, shadowOffsetY: 0, imageSmoothingEnabled: true,
    imageSmoothingQuality: 'low', globalCompositeOperation: 'source-over', letterSpacing: '0px', filter: 'none', dash: []
};

class DOMMatrix {
    constructor(init) {
        const parts = typeof init === 'string' ? matrixParts(init) : init ? [...init] : [1, 0, 0, 1, 0, 0];
        const [a, b, c, d, e, f] = parts.length === 16 ? [0, 1, 4, 5, 12, 13].map((idx) => parts[idx]) : parts;
        Object.assign(this, { a, b, c, d, e, f });
    }

    static fromMatrix(other = {}) {
        const { a = other.m11 ?? 1, b = other.m12 ?? 0, c = other.m21 ?? 0, d = other.m22 ?? 1, e = other.m41 ?? 0, f = other.m42 ?? 0 } = other;

        return new DOMMatrix([a, b, c, d, e, f]);
    }

    get is2D() { return true; }
    get isIdentity() { return String(this) === 'matrix(1, 0, 0, 1, 0, 0)'; }
    get list() { return [this.a, this.b, this.c, this.d, this.e, this.f]; }

    multiply(other) {
        const { a, b, c, d, e, f } = DOMMatrix.fromMatrix(other);

        return new DOMMatrix([
            this.a * a + this.c * b, this.b * a + this.d * b, this.a * c + this.c * d, this.b * c + this.d * d,
            this.a * e + this.c * f + this.e, this.b * e + this.d * f + this.f
        ]);
    }

    become(other) { return Object.assign(this, { a: other.a, b: other.b, c: other.c, d: other.d, e: other.e, f: other.f }); }
    multiplySelf(other) { return this.become(this.multiply(other)); }
    preMultiplySelf(other) { return this.become(DOMMatrix.fromMatrix(other).multiply(this)); }
    translate(x = 0, y = 0) { return this.multiply({ e: x, f: y }); }
    translateSelf(x, y) { return this.become(this.translate(x, y)); }
    scale(x = 1, y = x) { return this.multiply({ a: x, d: y }); }
    scaleSelf(x, y) { return this.become(this.scale(x, y)); }

    rotate(degrees = 0) {
        const turn = degrees * Math.PI / 180;
        const [sin, cos] = [Math.sin(turn), Math.cos(turn)];

        return this.multiply({ a: cos, b: sin, c: -sin, d: cos });
    }

    rotateSelf(degrees) { return this.become(this.rotate(degrees)); }

    inverse() {
        const { a, b, c, d, e, f } = this;
        const size = a * d - b * c;

        return new DOMMatrix([d, -b, -c, a, c * f - d * e, b * e - a * f].map((part) => part / size));
    }

    invertSelf() { return this.become(this.inverse()); }

    transformPoint(point = {}) {
        const { x = 0, y = 0, z = 0, w = 1 } = point;

        return new DOMPoint(this.a * x + this.c * y + this.e, this.b * x + this.d * y + this.f, z, w);
    }

    toFloat32Array() { return new Float32Array([this.a, this.b, 0, 0, this.c, this.d, 0, 0, 0, 0, 1, 0, this.e, this.f, 0, 1]); }
    toString() { return 'matrix(' + this.list.join(', ') + ')'; }
}

for(const [name, part] of Object.entries({ m11: 'a', m12: 'b', m21: 'c', m22: 'd', m41: 'e', m42: 'f' })) {
    Object.defineProperty(DOMMatrix.prototype, name, {
        get() { return this[part]; },
        set(value) { this[part] = value; }
    });
}

function matrixParts(text) {
    const parts = (text.match(/-?[\d.]+(e-?\d+)?/g) || []).map(Number);

    return text.startsWith('matrix') && parts.length >= 6 ? parts : [1, 0, 0, 1, 0, 0];
}

class DOMPoint {
    constructor(x = 0, y = 0, z = 0, w = 1) { Object.assign(this, { x, y, z, w }); }
    static fromPoint({ x, y, z, w } = {}) { return new DOMPoint(x, y, z, w); }
    matrixTransform(matrix) { return DOMMatrix.fromMatrix(matrix).transformPoint(this); }
}

const cornerRadii = (radii) => {
    const list = [radii ?? 0].flat().map((radius) => typeof radius === 'object' ? radius.x : radius);
    const [first, second = first, third = first, fourth = second] = list;

    return [first, second, third, fourth];
};

const pathShapes = {
    closePath() { this.__act('closePath'); },
    moveTo(x, y) { this.__act('moveTo', x, y); },
    lineTo(x, y) { this.__act('lineTo', x, y); },
    quadraticCurveTo(cx, cy, x, y) { this.__act('quadraticCurveTo', cx, cy, x, y); },
    bezierCurveTo(ax, ay, bx, by, x, y) { this.__act('bezierCurveTo', ax, ay, bx, by, x, y); },
    arcTo(ax, ay, bx, by, radius) { this.__act('arcTo', ax, ay, bx, by, radius); },
    rect(x, y, w, h) { this.__act('rect', x, y, w, h); },
    roundRect(x, y, w, h, radii) { this.__act('roundRect', x, y, w, h, ...cornerRadii(radii)); },

    arc(x, y, radius, start, end, isBackwards) {
        if(radius < 0) {
            throw new DOMException('The radius is negative.', 'IndexSizeError');
        }

        this.__act('arc', x, y, radius, start, end, isBackwards ? 1 : 0);
    },

    ellipse(x, y, rx, ry, turn, start, end, isBackwards) {
        this.__act('ellipse', x, y, rx, ry, turn, start, end, isBackwards ? 1 : 0);
    }
};

class Path2D {
    constructor(source) {
        this.steps = [];
        if(source instanceof Path2D) {
            this.steps = [...source.steps];
        }

        if(typeof source === 'string') {
            this.__parse(source);
        }
    }

    __act(name, ...numbers) { this.steps.push([name, numbers]); }

    __parse(text) {
        const kinds = [['moveTo', 2], ['lineTo', 2], ['quadraticCurveTo', 4], ['bezierCurveTo', 6], ['closePath', 0]];
        const parts = native.svgPath(text);
        for(let pos = 0; pos < parts.length;) {
            const [name, count] = kinds[parts[pos]];
            this.steps.push([name, parts.slice(pos + 1, pos + 1 + count)]);
            pos += count + 1;
        }
    }

    addPath(other, matrix) {
        if(!matrix) {
            this.steps.push(...other.steps);
            return;
        }

        const { a, b, c, d, e, f } = DOMMatrix.fromMatrix(matrix);
        this.steps.push(['save', []], ['transform', [a, b, c, d, e, f]], ...other.steps, ['restore', []]);
    }
}

Object.assign(Path2D.prototype, pathShapes);

class CanvasGradient {
    constructor(kind, at) { Object.assign(this, { kind, at, places: [], colors: [] }); }

    addColorStop(place, color) {
        if(!(place >= 0 && place <= 1)) {
            throw new DOMException('The stop is out of range.', 'IndexSizeError');
        }

        this.places.push(place);
        this.colors.push(String(color));
    }
}

class CanvasPattern {
    constructor(source, repeat) { Object.assign(this, { source, repeat: repeat || 'repeat', matrix: [1, 0, 0, 1, 0, 0] }); }
    setTransform(matrix) { this.matrix = DOMMatrix.fromMatrix(matrix).list; }
}

class ImageData {
    constructor(first, second, third) {
        const isSized = typeof first === 'number';
        const [data, width, height] = isSized ? [new Uint8ClampedArray(first * second * 4), first, second] : [first, second, third ?? first.length / 4 / second];
        Object.assign(this, { data, width, height, colorSpace: 'srgb' });
    }
}

class ImageBitmap {
    constructor(canvas) { keep(this, '__canvas', canvas); }
    get width() { return this.__canvas?.width ?? 0; }
    get height() { return this.__canvas?.height ?? 0; }
    close() { keep(this, '__canvas', null); }
}

function pictureSize(source) {
    if(isA(source, HTMLImageElement)) {
        return [source.naturalWidth, source.naturalHeight];
    }

    if(isA(source, HTMLVideoElement)) {
        return [source.videoWidth, source.videoHeight];
    }

    return [source.width, source.height];
}

function pictureId(source) {
    const node = source?.__canvas || source;
    if(!isA(node, Element)) {
        throw new TypeError('This is not a picture that can be drawn.');
    }

    return node.__id;
}

const genericFonts = { 'sans-serif': 'Arial', serif: 'Times New Roman' };
const fontWeights = { normal: 400, bold: 700, bolder: 700, lighter: 300 };
const fontUnits = { px: 1, pt: 4 / 3, em: 16, rem: 16, '%': 0.16, vh: 8, vw: 12 };

function parseFont(text) {
    const parts = /^(.*?)(?:^|\s)([\d.]+)(px|pt|em|rem|%|vh|vw)(?:\s*\/\s*\S+)?\s+(.+)$/.exec(String(text).trim());
    if(!parts) {
        return null;
    }

    const words = parts[1].split(/\s+/);
    const weight = words.map((word) => fontWeights[word] || (/^\d00$/.test(word) ? Number(word) : 0)).find((value) => value && value !== 400) || 400;
    const names = parts[4].split(',').map((name) => familyOf(name.trim())).map((name) => genericFonts[name] || name);

    return { size: parts[2] * fontUnits[parts[3]], weight, isItalic: /italic|oblique/.test(parts[1]), names: names.join('\n') };
}

class TextMetrics {
    constructor([width = 0, left = 0, right = 0, top = 0, bottom = 0, ascent = 0, descent = 0]) {
        Object.assign(this, {
            width, actualBoundingBoxLeft: left, actualBoundingBoxRight: right, actualBoundingBoxAscent: top,
            actualBoundingBoxDescent: bottom, fontBoundingBoxAscent: ascent, fontBoundingBoxDescent: descent,
            emHeightAscent: ascent, emHeightDescent: descent, alphabeticBaseline: 0
        });
    }
}

class CanvasRenderingContext2D {
    constructor(canvas) {
        keep(this, 'canvas', canvas);
        keep(this, '__id', canvas.__id);
        this.__fresh();
    }

    __fresh() {
        keep(this, '__values', { ...canvasDefaults });
        keep(this, '__stack', []);
        keep(this, '__matrices', []);
        keep(this, '__matrix', new DOMMatrix());
        this.font = canvasDefaults.font;
    }

    __act(name, ...numbers) {
        if(numbers.every((number) => Number.isFinite(+number))) {
            native.canvasAct(this.__id, canvasOps[name], numbers.map(Number));
        }
    }

    __style(name, value) {
        const target = canvasStyles[name];
        if(value instanceof CanvasGradient || value instanceof CanvasPattern) {
            this.__values[name] = value;
            return;
        }

        const color = native.canvasColor(this.__id, target, String(value));
        if(color) {
            this.__values[name] = color;
        }
    }

    __ink(name) {
        const value = this.__values[name];
        const isStroke = name === 'strokeStyle';
        if(value instanceof CanvasGradient) {
            native.canvasRamp(this.__id, isStroke, value.kind, value.at, value.places, value.colors);
        }

        if(value instanceof CanvasPattern) {
            native.canvasTile(this.__id, isStroke, pictureId(value.source), value.repeat, value.matrix);
        }
    }

    getContextAttributes() { return { alpha: true, colorSpace: 'srgb', desynchronized: false, willReadFrequently: false }; }
    isContextLost() { return false; }

    save() {
        this.__stack.push({ ...this.__values });
        this.__matrices.push(this.__matrix.list);
        this.__act('save');
    }

    restore() {
        if(!this.__stack.length) {
            return;
        }

        keep(this, '__values', this.__stack.pop());
        keep(this, '__matrix', new DOMMatrix(this.__matrices.pop()));
        this.__act('restore');
    }

    reset() {
        this.__act('reset');
        this.__fresh();
    }

    __move(name, matrix, ...numbers) {
        if(numbers.every(Number.isFinite)) {
            this.__matrix.become(matrix);
            this.__act(name, ...numbers);
        }
    }

    scale(x, y) { this.__move('scale', this.__matrix.scale(x, y), +x, +y); }
    rotate(turn) { this.__move('rotate', this.__matrix.rotate(turn * 180 / Math.PI), +turn); }
    translate(x, y) { this.__move('translate', this.__matrix.translate(x, y), +x, +y); }
    transform(a, b, c, d, e, f) { this.__move('transform', this.__matrix.multiply({ a, b, c, d, e, f }), +a, +b, +c, +d, +e, +f); }
    resetTransform() { this.setTransform(1, 0, 0, 1, 0, 0); }
    getTransform() { return new DOMMatrix(this.__matrix.list); }

    setTransform(...parts) {
        const matrix = typeof parts[0] === 'number' ? new DOMMatrix(parts) : DOMMatrix.fromMatrix(parts[0]);
        this.__move('setTransform', matrix, ...matrix.list.map(Number));
    }

    beginPath() { this.__act('beginPath'); }

    __along(path, run) {
        if(!(path instanceof Path2D)) {
            return run();
        }

        this.__act('beginPath');
        path.steps.forEach(([name, numbers]) => this.__act(name, ...numbers));
        const result = run();
        this.__act('beginPath');

        return result;
    }

    fill(path, rule) {
        const kind = typeof path === 'string' ? path : rule;
        this.__ink('fillStyle');
        this.__along(path, () => this.__act('fill', kind === 'evenodd' ? 1 : 0));
    }

    stroke(path) {
        this.__ink('strokeStyle');
        this.__along(path, () => this.__act('stroke'));
    }

    clip(path, rule) {
        const kind = typeof path === 'string' ? path : rule;
        this.__along(path, () => this.__act('clip', kind === 'evenodd' ? 1 : 0));
    }

    fillRect(x, y, w, h) {
        this.__ink('fillStyle');
        this.__act('fillRect', x, y, w, h);
    }

    strokeRect(x, y, w, h) {
        this.__ink('strokeStyle');
        this.__act('strokeRect', x, y, w, h);
    }

    clearRect(x, y, w, h) { this.__act('clearRect', x, y, w, h); }

    isPointInPath(...args) {
        const path = args[0] instanceof Path2D ? args.shift() : null;
        const [x, y, rule] = args;

        return this.__along(path, () => native.canvasHits(this.__id, x, y, rule === 'evenodd' ? 1 : 0, false));
    }

    isPointInStroke(...args) {
        const path = args[0] instanceof Path2D ? args.shift() : null;

        return this.__along(path, () => native.canvasHits(this.__id, args[0], args[1], 0, true));
    }

    setLineDash(list) {
        const dash = [...list].map(Number);
        this.__values.dash = dash.length % 2 ? [...dash, ...dash] : dash;
        this.__act('setLineDash', ...this.__values.dash);
    }

    getLineDash() { return [...this.__values.dash]; }

    createLinearGradient(...at) { return new CanvasGradient(0, at); }
    createRadialGradient(...at) { return new CanvasGradient(1, at); }
    createConicGradient(...at) { return new CanvasGradient(2, at); }

    createPattern(source, repeat) {
        pictureId(source);

        return new CanvasPattern(source, repeat);
    }

    drawImage(source, ...at) {
        const id = pictureId(source);
        const [width, height] = pictureSize(source);
        if(!width || !height) {
            return;
        }

        const full = {
            2: () => [0, 0, width, height, at[0], at[1], width, height],
            4: () => [0, 0, width, height, ...at],
            8: () => at
        }[at.length];
        if(!full) {
            throw new TypeError('drawImage needs 3, 5 or 9 arguments.');
        }

        const numbers = full().map(Number);
        if(numbers.every(Number.isFinite)) {
            native.canvasPicture(this.__id, id, numbers);
        }
    }

    get __spacing() { return parseFloat(this.__values.letterSpacing) || 0; }
    measureText(text) { return new TextMetrics(native.canvasMeasure(this.__id, String(text), this.__spacing)); }

    __write(text, x, y, limit, isStroke) {
        const line = String(text).replace(/[\t\n\f\r]/g, ' ');
        const size = this.measureText(line);
        const isTight = limit !== undefined && size.width > limit;
        const width = isTight ? limit : size.width;
        const { textAlign, textBaseline, direction } = this.__values;
        const isLeft = textAlign === 'left' || textAlign === (direction === 'rtl' ? 'end' : 'start');
        const left = textAlign === 'center' ? x - width / 2 : isLeft ? x : x - width;
        const { fontBoundingBoxAscent: ascent, fontBoundingBoxDescent: descent } = size;
        const shifts = { top: ascent, hanging: ascent * 0.8, middle: (ascent - descent) / 2, bottom: -descent, ideographic: -descent };
        this.__ink(isStroke ? 'strokeStyle' : 'fillStyle');
        if(Number.isFinite(left) && Number.isFinite(+y)) {
            native.canvasText(this.__id, line, [left, +y + (shifts[textBaseline] || 0), isTight ? limit / size.width : 1, this.__spacing], isStroke);
        }
    }

    fillText(text, x, y, limit) { this.__write(text, x, y, limit, false); }
    strokeText(text, x, y, limit) { this.__write(text, x, y, limit, true); }

    createImageData(width, height) {
        return typeof width === 'object' ? new ImageData(width.width, width.height) : new ImageData(Math.abs(width), Math.abs(height));
    }

    getImageData(x, y, width, height) {
        guardCanvas(this.__id);
        const [w, h] = [Math.trunc(width), Math.trunc(height)];

        return new ImageData(new Uint8ClampedArray(native.canvasRead(this.__id, Math.trunc(x), Math.trunc(y), w, h)), w, h);
    }

    putImageData(image, x, y, left = 0, top = 0, width = image.width, height = image.height) {
        const { data } = image;
        const [startX, startY] = [Math.max(0, left), Math.max(0, top)];
        const area = [x, y, startX, startY, Math.min(width, image.width - startX), Math.min(height, image.height - startY)];
        native.canvasWrite(this.__id, new Uint8Array(data.buffer, data.byteOffset, data.byteLength), image.width, area.map(Math.trunc));
    }

    drawFocusIfNeeded() {}
}

Object.assign(CanvasRenderingContext2D.prototype, pathShapes);

function guardCanvas(id) {
    if(native.canvasSealed(id)) {
        throw new DOMException('The canvas holds a picture from another site.', 'SecurityError');
    }
}

const canvasSetters = {
    fillStyle(value) { this.__style('fillStyle', value); },
    strokeStyle(value) { this.__style('strokeStyle', value); },
    shadowColor(value) { this.__style('shadowColor', value); },
    font(value) {
        const font = parseFont(value);
        if(font) {
            this.__values.font = String(value);
            native.canvasFont(this.__id, font.size, font.weight, font.isItalic, font.names);
        }
    }
};

for(const name of ['lineWidth', 'miterLimit', 'globalAlpha', 'lineDashOffset', 'shadowBlur']) {
    canvasSetters[name] = function(value) {
        if(Number.isFinite(+value)) {
            this.__values[name] = +value;
            this.__act(name, value);
        }
    };
}

for(const name of ['shadowOffsetX', 'shadowOffsetY']) {
    canvasSetters[name] = function(value) {
        this.__values[name] = +value || 0;
        this.__act('shadowOffset', this.__values.shadowOffsetX, this.__values.shadowOffsetY);
    };
}

for(const name of ['lineCap', 'lineJoin', 'globalCompositeOperation', 'imageSmoothingEnabled']) {
    canvasSetters[name] = function(value) {
        this.__values[name] = name === 'imageSmoothingEnabled' ? !!value : String(value);
        native.canvasWord(this.__id, name, String(this.__values[name]));
    };
}

for(const name of Object.keys(canvasDefaults)) {
    const set = canvasSetters[name] || function(value) { this.__values[name] = value; };
    Object.defineProperty(CanvasRenderingContext2D.prototype, name, { get() { return this.__values[name]; }, set, enumerable: true, configurable: true });
}

class ImageBitmapRenderingContext {
    constructor(context) { keep(this, '__context', context); }
    get canvas() { return this.__context.canvas; }

    transferFromImageBitmap(bitmap) {
        const canvas = this.canvas;
        if(!bitmap) {
            this.__context.clearRect(0, 0, canvas.width, canvas.height);
            return;
        }

        canvas.width = bitmap.width;
        canvas.height = bitmap.height;
        this.__context.drawImage(bitmap, 0, 0);
        bitmap.close();
    }
}

const contextFamilies = { '2d': '2d', bitmaprenderer: '2d', webgl: 'webgl', 'experimental-webgl': 'webgl', webgl2: 'webgl2' };

function contextOf(canvas, kind, options) {
    const family = contextFamilies[kind];
    if(!family || canvas.__family && canvas.__family !== family) {
        return null;
    }

    if(family !== '2d' && !canvas.__context) {
        const context = openWebGL(canvas, family, options);
        if(context) {
            keep(canvas, '__context', context);
            keep(canvas, '__family', family);
        }

        return context;
    }

    if(!canvas.__context) {
        keep(canvas, '__family', family);
        native.canvasOpen(canvas.__id);
        keep(canvas, '__context', new CanvasRenderingContext2D(canvas));
    }

    if(kind !== 'bitmaprenderer') {
        return canvas.__context;
    }

    if(!canvas.__frames) {
        keep(canvas, '__frames', new ImageBitmapRenderingContext(canvas.__context));
    }

    return canvas.__frames;
}

function pictureBytes(canvas) {
    contextOf(canvas, canvas.__family || '2d');
    if(canvas.__family !== '2d') {
        native.glLook(canvas.__id);
    }

    guardCanvas(canvas.__id);

    return native.canvasPng(canvas.__id);
}

const canvasMethods = {
    getContext(kind, options) { return contextOf(this, String(kind), options); },

    toDataURL() {
        const bytes = pictureBytes(this);

        return bytes.byteLength ? 'data:image/png;base64,' + native.toBase64(new Uint8Array(bytes)) : 'data:,';
    },

    toBlob(run) {
        const blob = new Blob([pictureBytes(this)], { type: 'image/png' });
        setTimeout(() => run(blob), 0);
    },

    setAttribute(name, value) {
        HTMLElement.prototype.setAttribute.call(this, name, value);
        if(!['width', 'height'].includes(String(name).toLowerCase()) || !this.__context) {
            return;
        }

        if(this.__family !== '2d') {
            native.glResize(this.__id);
            return;
        }

        native.canvasOpen(this.__id);
        this.__context.__fresh();
    }
};

Object.assign(HTMLCanvasElement.prototype, canvasMethods);
for(const [name, fallback] of [['width', 300], ['height', 150]]) {
    Object.defineProperty(HTMLCanvasElement.prototype, name, {
        get() {
            const value = parseInt(this.getAttribute(name), 10);

            return value >= 0 ? value : fallback;
        },
        set(value) { this.setAttribute(name, Math.max(0, Math.trunc(+value) || 0)); },
        configurable: true,
        enumerable: true
    });
}

class OffscreenCanvas extends EventTarget {
    constructor(width, height) {
        super();
        const canvas = document.createElement('canvas');
        canvas.width = width;
        canvas.height = height;
        keep(this, '__canvas', canvas);
    }

    get width() { return this.__canvas.width; }
    set width(value) { this.__canvas.width = value; }
    get height() { return this.__canvas.height; }
    set height(value) { this.__canvas.height = value; }
    getContext(kind, options) { return this.__canvas.getContext(kind, options); }
    convertToBlob() { return new Promise((resolve) => this.__canvas.toBlob(resolve)); }

    transferToImageBitmap() {
        const { width, height } = this;
        const bitmap = new ImageBitmap(this.__canvas);
        keep(this, '__canvas', new OffscreenCanvas(width, height).__canvas);

        return bitmap;
    }
}

async function loadPicture(source) {
    if(!isA(source, Blob)) {
        return source;
    }

    const image = document.createElement('img');
    image.src = URL.createObjectURL(source);
    await new Promise((resolve, reject) => {
        image.onload = resolve;
        image.onerror = () => reject(new DOMException('The picture could not be read.', 'InvalidStateError'));
    });

    return image;
}

async function createImageBitmap(source, ...rest) {
    const picture = await loadPicture(source);
    const isCut = typeof rest[0] === 'number';
    const options = (isCut ? rest[4] : rest[0]) || {};
    const [fullWidth, fullHeight] = pictureSize(picture);
    const [x, y, width, height] = isCut ? rest : [0, 0, fullWidth, fullHeight];
    const sheet = new OffscreenCanvas(options.resizeWidth || width, options.resizeHeight || height);
    const context = sheet.getContext('2d');
    if(isA(picture, ImageData)) {
        context.putImageData(picture, -x, -y);

        return sheet.transferToImageBitmap();
    }

    context.drawImage(picture, x, y, width, height, 0, 0, sheet.width, sheet.height);

    return sheet.transferToImageBitmap();
}
