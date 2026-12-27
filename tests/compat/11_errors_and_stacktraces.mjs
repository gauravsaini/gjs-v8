// 11: Error handling, error subclasses, and stack traces
function innerBoom() {
    throw new TypeError('bad-argument');
}

function outerCall() {
    return innerBoom();
}

let msg = '';
let name = '';
let hasInnerFrame = false;
let hasOuterFrame = false;

try {
    outerCall();
} catch (e) {
    name = e.name;
    msg = e.message;
    const st = String(e.stack || '');
    hasInnerFrame = st.includes('innerBoom');
    hasOuterFrame = st.includes('outerCall');
}

print(`error=${name}:${msg}`);
print(`frames=${hasInnerFrame},${hasOuterFrame}`);
