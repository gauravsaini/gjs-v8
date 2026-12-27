// Self-contained regression test for GNOME Shell 49 Extension + SignalTracker
// + GObject.registerClass subclassing lifecycle.
// Runs identically on /usr/bin/gjs 1.86.0, gjs-v8 --engine=v8, and --engine=spidermonkey.

import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import GObject from 'gi://GObject';

function assert(cond, msg) {
    if (!cond)
        throw new Error('ASSERTION FAILED: ' + msg);
}

// --- 1. Minimal faithful GNOME Shell 49 SignalTracker ---
const destroyableTypes = [];

function registerDestroyableType(gtype) {
    if (!GObject.type_is_a(gtype, GObject.Object))
        throw new Error(`${gtype} is not a GObject subclass`);
    if (!GObject.signal_lookup('destroy', gtype))
        throw new Error(`${gtype} does not have a destroy signal`);
    destroyableTypes.push(gtype);
}

function hasDestroySignal(obj) {
    return destroyableTypes.some(type => obj instanceof type);
}

class SignalTrackerImpl {
    constructor(owner) {
        this._owner = owner;
        this._map = new Map();
    }

    _getSignalData(obj) {
        let data = this._map.get(obj);
        if (!data) {
            data = { signalIds: [], destroyId: 0 };
            this._map.set(obj, data);
            if (hasDestroySignal(obj)) {
                data.destroyId = obj.connect('destroy', () => this.untrack(obj));
            }
        }
        return data;
    }

    track(obj, ...signalIds) {
        const data = this._getSignalData(obj);
        data.signalIds.push(...signalIds);
    }

    untrack(obj) {
        const data = this._map.get(obj);
        if (!data)
            return;
        this._map.delete(obj);
        if (data.destroyId)
            obj.disconnect(data.destroyId);
        for (const id of data.signalIds)
            this._owner.disconnect(id);
    }

    clear() {
        for (const obj of [...this._map.keys()])
            this.untrack(obj);
    }
}

const trackers = new Map();
function getTracker(emitter) {
    let t = trackers.get(emitter);
    if (!t) {
        t = new SignalTrackerImpl(emitter);
        trackers.set(emitter, t);
    }
    return t;
}

function connectObject(emitter, ...args) {
    const ids = [];
    let i = 0;
    while (i + 1 < args.length) {
        const sig = args[i];
        const fn = args[i + 1];
        if (typeof sig !== 'string' || typeof fn !== 'function')
            break;
        let flags = 0;
        let step = 2;
        if (typeof args[i + 2] === 'number') {
            flags = args[i + 2];
            step = 3;
        }
        const id = (flags & GObject.ConnectFlags.AFTER)
            ? emitter.connect_after(sig, fn)
            : emitter.connect(sig, fn);
        ids.push(id);
        i += step;
    }
    const obj = args[i] ?? globalThis;
    getTracker(emitter).track(obj, ...ids);
}

function disconnectObject(emitter, obj) {
    trackers.get(emitter)?.untrack(obj);
}

GObject.Object.prototype.connectObject = function (...args) {
    return connectObject(this, ...args);
};
GObject.Object.prototype.disconnectObject = function (...args) {
    return disconnectObject(this, ...args);
};

// --- 2. GObject.registerClass (static symbols + Signals + Properties) ---
const ShellActor = GObject.registerClass(
class ShellActor extends GObject.Object {
    static [GObject.GTypeName] = 'GjsV8Shell49TestActor';
    static [GObject.signals] = {
        'destroy': {},
        'activated': { param_types: [GObject.TYPE_STRING] },
    };
    static [GObject.properties] = {
        'label': GObject.ParamSpec.string(
            'label', 'Label', 'Actor label',
            GObject.ParamFlags.READWRITE, 'initial'
        ),
        'active': GObject.ParamSpec.boolean(
            'active', 'Active', 'Active state',
            GObject.ParamFlags.READWRITE, false
        ),
    };

    constructor(params = {}) {
        super(params);
        this._destroyed = false;
    }

    activate(tag) {
        this.active = true;
        this.emit('activated', tag);
    }

    destroy() {
        if (this._destroyed)
            return;
        this._destroyed = true;
        this.emit('destroy');
    }
});
registerDestroyableType(ShellActor);

const TransientSignalHolder = GObject.registerClass(
class TransientSignalHolder extends GObject.Object {
    static [GObject.GTypeName] = 'GjsV8Shell49TransientSignalHolder';
    static [GObject.signals] = {
        'destroy': {},
    };

    constructor(owner) {
        super();
        if (hasDestroySignal(owner))
            owner.connectObject('destroy', () => this.destroy(), this);
    }

    destroy() {
        this.emit('destroy');
    }
});
registerDestroyableType(TransientSignalHolder);

// --- 3. GNOME Shell 49 Extension & InjectionManager Lifecycle ---
class ExtensionBase {
    constructor(metadata) {
        this.metadata = metadata;
        this.uuid = metadata.uuid;
        this.path = metadata.path;
        this.dir = metadata.dir;
    }
    enable() {}
    disable() {}
}

class InjectionManager {
    #saved = new Map();

    overrideMethod(proto, name, createFn) {
        let m = this.#saved.get(proto);
        if (!m) {
            m = new Map();
            this.#saved.set(proto, m);
        }
        const orig = proto[name];
        m.set(name, orig);
        proto[name] = createFn(orig);
    }

    clear() {
        for (const [proto, m] of this.#saved) {
            for (const [name, orig] of m) {
                if (orig === undefined)
                    delete proto[name];
                else
                    proto[name] = orig;
            }
        }
        this.#saved.clear();
    }
}

class SamplePanelIndicator extends ShellActor {
    static [GObject.GTypeName] = 'GjsV8Shell49SamplePanelIndicator';
    static {
        GObject.registerClass(this);
    }

    constructor(title) {
        super({ label: title });
        this.events = [];
    }
}

const ShellHost = {
    describe() { return 'host'; },
};

class SampleShell49Extension extends ExtensionBase {
    enable() {
        this._actor = new SamplePanelIndicator('status-v49');
        this._holder = new TransientSignalHolder(this._actor);
        this._events = [];
        this._actor.connectObject(
            'activated', (_src, tag) => this._events.push('act:' + tag),
            'notify::label', () => this._events.push('label:' + this._actor.label),
            this._holder
        );
        this._injection = new InjectionManager();
        this._injection.overrideMethod(ShellHost, 'describe', orig => function () {
            return orig.call(this) + '+sample49';
        });
    }

    disable() {
        this._injection?.clear();
        this._injection = null;
        this._actor?.destroy();
        this._actor = null;
        this._holder = null;
    }
}

// --- 4. Execute Full Lifecycle Assertions ---
const ext = new SampleShell49Extension({
    uuid: 'sample49@gjs-v8.test',
    name: 'Sample 49',
    path: '/tmp',
    dir: Gio.File.new_for_path('/tmp'),
});

// Enable -> verify properties, signals, GType inheritance, and InjectionManager
ext.enable();
assert(ext._actor instanceof SamplePanelIndicator, 'actor instanceof SamplePanelIndicator');
assert(ext._actor instanceof ShellActor, 'actor instanceof ShellActor');
assert(ext._actor instanceof GObject.Object, 'actor instanceof GObject.Object');
assert(ext._actor.label === 'status-v49', 'initial label property');
assert(ShellHost.describe() === 'host+sample49', 'InjectionManager override active');

ext._actor.activate('click1');
ext._actor.label = 'updated-v49';
assert(ext._actor.active === true, 'active property toggled');
assert(ext._events.join(',') === 'act:click1,label:updated-v49', 'signal tracker received events: ' + ext._events.join(','));

// Disable -> destroy actor -> TransientSignalHolder cascades disconnect -> InjectionManager restores
const savedActor = ext._actor;
ext.disable();
assert(ShellHost.describe() === 'host', 'InjectionManager restored original');
savedActor.activate('after-disable');
assert(ext._events.length === 2, 'no signals delivered after destroy cascade, got ' + ext._events.length);

// Re-enable cycle (GNOME Shell unlock/re-enable pattern)
ext.enable();
ext._actor.activate('cycle2');
assert(ext._events.join(',') === 'act:cycle2', 'second enable cycle clean');
ext.disable();

print('SHELL49_LIFECYCLE_TEST_PASS:uuid=' + ext.uuid + ':cycles=2');
