const native = {};
const nativeTimes = {};
const nativeNow = () => Date.now();

function countNative(name, run) {
    const entry = nativeTimes[name] = [0, 0];

    return (...parts) => {
        const start = nativeNow();
        try {
            return run(...parts);
        } finally {
            entry[0]++;
            entry[1] += nativeNow() - start;
        }
    };
}

for(const [name, run] of Object.entries(globalThis.__native)) {
    native[name] = typeof run === 'function' ? countNative(name, run) : run;
}

delete globalThis.__native;
globalThis.__natives = () => {
    const rows = Object.entries(nativeTimes).filter((row) => row[1][0]).sort((a, b) => b[1][1] - a[1][1]);

    return rows.slice(0, 40).map(([name, [count, time]]) => name + ' ' + count + 'x ' + time.toFixed(1) + 'ms').join('\n');
};
