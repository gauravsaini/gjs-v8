// 22: GObject.bind_property, imports.signals, imports.mainloop & connectObject/disconnectObject
import GObject from 'gi://GObject';

const Signals = imports.signals;
const Mainloop = imports.mainloop;

const SyncModel = GObject.registerClass({
    GTypeName: 'GjsCompatBindSyncModel',
    Properties: {
        'title': GObject.ParamSpec.string(
            'title', 'Title', 'Synced title',
            GObject.ParamFlags.READWRITE | GObject.ParamFlags.CONSTRUCT,
            'default'
        ),
    },
    Signals: {
        'ping': { param_types: [GObject.TYPE_STRING] },
    },
}, class SyncModel extends GObject.Object {});

// Note: stock /usr/bin/gjs 1.86.0 leaves connectObject/disconnectObject to GNOME Shell's
// SignalTracker, whereas gjs-v8 installs them on GObject.Object.prototype. Provide a
// minimal SignalTracker-compatible fallback ONLY when absent so the oracle matches.
if (typeof SyncModel.prototype.connectObject !== 'function') {
    const _tracked = new WeakMap();
    SyncModel.prototype.connectObject = function (...args) {
        const owner = args.pop();
        let byOwner = _tracked.get(this);
        if (!byOwner) {
            byOwner = new Map();
            _tracked.set(this, byOwner);
        }
        let ids = byOwner.get(owner);
        if (!ids) {
            ids = [];
            byOwner.set(owner, ids);
        }
        for (let i = 0; i + 1 < args.length; i += 2) {
            const sig = args[i];
            const cb = args[i + 1];
            ids.push(this.connect(sig, cb));
        }
    };
    SyncModel.prototype.disconnectObject = function (owner) {
        const byOwner = _tracked.get(this);
        if (!byOwner)
            return;
        const ids = byOwner.get(owner);
        if (!ids)
            return;
        for (const id of ids) {
            if (GObject.signal_handler_is_connected(this, id))
                this.disconnect(id);
        }
        byOwner.delete(owner);
    };
}

// 1. Bidirectional GObject property binding with SYNC_CREATE
const src = new SyncModel({ title: 'alpha' });
const dst = new SyncModel({ title: 'stale' });
const binding = src.bind_property(
    'title',
    dst,
    'title',
    GObject.BindingFlags.SYNC_CREATE | GObject.BindingFlags.BIDIRECTIONAL
);
const afterSyncCreate = `${src.title}/${dst.title}`;
src.title = 'beta';
const afterForward = `${src.title}/${dst.title}`;
dst.title = 'gamma';
const afterReverse = `${src.title}/${dst.title}`;
binding.unbind();
src.title = 'delta';
const afterUnbind = `${src.title}/${dst.title}`;

// 2. connectObject / disconnectObject lifecycle
const owner = new SyncModel({ title: 'owner' });
const objEvents = [];
src.connectObject('ping', (_o, msg) => objEvents.push(`ping:${msg}`), owner);
src.emit('ping', 'one');
src.emit('ping', 'two');
src.disconnectObject(owner);
src.emit('ping', 'three');

// 3. imports.signals.addSignalMethods
class PlainBus {}
Signals.addSignalMethods(PlainBus.prototype);
const bus = new PlainBus();
const busEvents = [];
const sid = bus.connect('changed', (_emitter, key, val) => busEvents.push(`${key}=${val}`));
const conn1 = bus.signalHandlerIsConnected(sid);
bus.emit('changed', 'theme', 'dark');
bus.disconnect(sid);
const conn2 = bus.signalHandlerIsConnected(sid);
bus.emit('changed', 'theme', 'light');

// 4. imports.mainloop (idle_add, timeout_add, source_remove, run, quit)
const mlEvents = [];
const cancelledId = Mainloop.timeout_add(5000, () => {
    mlEvents.push('never');
    return false;
});
Mainloop.source_remove(cancelledId);

Mainloop.idle_add(() => {
    mlEvents.push('idle');
    return false;
});
Mainloop.timeout_add(10, () => {
    mlEvents.push('timeout');
    Mainloop.quit('compat22');
    return false;
});
Mainloop.run('compat22');

print(`bind=${afterSyncCreate}|${afterForward}|${afterReverse}|${afterUnbind}`);
print(`connect_object=${objEvents.join(',')}`);
print(`js_signals=conn:${conn1}->${conn2},events:${busEvents.join(',')}`);
print(`mainloop=${mlEvents.join(',')}`);
