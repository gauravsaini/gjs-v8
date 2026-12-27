// 12: Representative GNOME Shell 45+ ESM Extension lifecycle simulation
import GLib from 'gi://GLib';
import GObject from 'gi://GObject';
import Gio from 'gi://Gio';

const IndicatorController = GObject.registerClass({
    GTypeName: 'GjsCompatShellIndicatorController',
    Properties: {
        'active': GObject.ParamSpec.boolean(
            'active', 'Active', 'Indicator active state',
            GObject.ParamFlags.READWRITE, false
        ),
    },
    Signals: {
        'toggled': { param_types: [GObject.TYPE_BOOLEAN] },
    },
}, class IndicatorController extends GObject.Object {
    toggle() {
        this.active = !this.active;
        this.emit('toggled', this.active);
    }
});

class SampleExtension {
    constructor(metadata) {
        this.metadata = metadata;
        this._controller = null;
        this._action = null;
        this._signals = [];
        this._timeoutId = 0;
        this.events = [];
    }

    enable() {
        this.events.push(`enable:${this.metadata.uuid}`);
        this._controller = new IndicatorController({ active: false });
        this._action = new Gio.SimpleAction({ name: 'toggle-indicator', enabled: true });

        const s1 = this._controller.connect('toggled', (_ctrl, state) => {
            this.events.push(`toggled:${state}`);
        });
        const s2 = this._action.connect('activate', () => {
            this._controller.toggle();
        });
        this._signals.push([this._controller, s1], [this._action, s2]);

        this._timeoutId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 10, () => {
            this._action.activate(null);
            this._timeoutId = 0;
            return GLib.SOURCE_REMOVE;
        });
    }

    disable() {
        if (this._timeoutId) {
            GLib.source_remove(this._timeoutId);
            this._timeoutId = 0;
        }
        for (const [obj, hid] of this._signals) {
            obj.disconnect(hid);
        }
        this._signals = [];
        this._action = null;
        this._controller = null;
        this.events.push(`disable:${this.metadata.uuid}`);
    }
}

const ext = new SampleExtension({ uuid: 'demo@gjs-v8.gnome.org' });
const loop = new GLib.MainLoop(null, false);

ext.enable();
GLib.timeout_add(GLib.PRIORITY_DEFAULT, 25, () => {
    ext.disable();
    loop.quit();
    return GLib.SOURCE_REMOVE;
});
loop.run();

print(`shell_ext=${ext.events.join('|')}`);
