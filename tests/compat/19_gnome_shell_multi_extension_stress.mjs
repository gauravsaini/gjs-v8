// 19: GNOME Shell 45+ multi-extension concurrent stress test (3 extensions x 3 enable/disable cycles + GC)
import GLib from 'gi://GLib';
import GObject from 'gi://GObject';
import Gio from 'gi://Gio';
import Cairo from 'cairo';
import system from 'system';

Gio._promisify(Gio.File.prototype, 'load_contents_async', 'load_contents_finish');

const ExtensionState = GObject.registerClass({
    GTypeName: 'GjsCompatMultiExtState',
    Properties: {
        'ticks': GObject.ParamSpec.int(
            'ticks', 'Ticks', 'Tick count',
            GObject.ParamFlags.READWRITE | GObject.ParamFlags.CONSTRUCT,
            0, 1000, 0
        ),
    },
    Signals: {
        'ticked': { param_types: [GObject.TYPE_INT] },
    },
}, class ExtensionState extends GObject.Object {
    tick() {
        this.ticks = this.ticks + 1;
        this.emit('ticked', this.ticks);
    }
});

class ShellExtension {
    constructor(uuid) {
        this.uuid = uuid;
        this._state = null;
        this._action = null;
        this._signals = [];
        this._timeoutId = 0;
        this.tickCount = 0;
        this.asyncLoads = 0;
        this.cairoDraws = 0;
        this.lingeringHandlers = 0;
    }

    enable(onReady) {
        this._state = new ExtensionState({ ticks: 0 });
        this._action = Gio.SimpleAction.new_stateful(
            `action-${this.uuid}`,
            null,
            GLib.Variant.new_int32(0)
        );

        const s1 = this._state.connect('ticked', (_obj, n) => {
            this.tickCount += 1;
            this._action.change_state(GLib.Variant.new_int32(n));
        });
        const s2 = this._action.connect('change-state', (act, val) => {
            act.set_state(val);
        });
        this._signals.push([this._state, s1], [this._action, s2]);

        // Exercise Cairo drawing per enable cycle
        const surface = new Cairo.ImageSurface(Cairo.Format.ARGB32, 16, 16);
        const cr = new Cairo.Context(surface);
        cr.setSourceRGB(0.2, 0.6, 0.9);
        cr.rectangle(0, 0, 16, 16);
        cr.fill();
        if (surface.getWidth() === 16 && surface.getHeight() === 16) {
            this.cairoDraws += 1;
        }

        let timerDone = false;
        let asyncDone = false;
        const maybeDone = () => {
            if (timerDone && asyncDone) {
                onReady();
            }
        };

        this._timeoutId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 5, () => {
            this._timeoutId = 0;
            this._state.tick();
            timerDone = true;
            maybeDone();
            return GLib.SOURCE_REMOVE;
        });

        (async () => {
            const file = Gio.File.new_for_path('/etc/hosts');
            const [bytes] = await file.load_contents_async(null);
            const text = new TextDecoder('utf-8').decode(bytes);
            if (text.includes('localhost')) {
                this.asyncLoads += 1;
            }
            asyncDone = true;
            maybeDone();
        })();
    }

    disable() {
        if (this._timeoutId) {
            GLib.source_remove(this._timeoutId);
            this._timeoutId = 0;
        }
        for (const [obj, hid] of this._signals) {
            obj.disconnect(hid);
            if (GObject.signal_handler_is_connected(obj, hid)) {
                this.lingeringHandlers += 1;
            }
        }
        this._signals = [];
        this._action = null;
        this._state = null;
    }
}

const extensions = [
    new ShellExtension('ext-alpha'),
    new ShellExtension('ext-beta'),
    new ShellExtension('ext-gamma'),
];

const loop = new GLib.MainLoop(null, false);
const lifecycle = [];
let cycle = 0;
const TOTAL_CYCLES = 3;

function runNextCycle() {
    if (cycle >= TOTAL_CYCLES) {
        loop.quit();
        return;
    }
    cycle += 1;
    lifecycle.push(`c${cycle}:enable`);
    let pending = extensions.length;
    for (const ext of extensions) {
        ext.enable(() => {
            pending -= 1;
            if (pending === 0) {
                for (const e of extensions) {
                    e.disable();
                }
                lifecycle.push(`c${cycle}:disable`);
                system.gc();
                runNextCycle();
            }
        });
    }
}

runNextCycle();
loop.run();

const summary = extensions
    .map(e => `${e.uuid}:t=${e.tickCount},a=${e.asyncLoads},c=${e.cairoDraws},l=${e.lingeringHandlers}`)
    .join('|');

print(`cycles=${lifecycle.join(',')}`);
print(`stress=${summary}`);
