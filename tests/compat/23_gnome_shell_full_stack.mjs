// 23: Full-stack GNOME Shell/App workflow (GTK 4 subclass + live D-Bus + Cairo + Gio._promisify + GLib.Variant + GC)
import GLib from 'gi://GLib';
import GObject from 'gi://GObject';
import Gio from 'gi://Gio';
import Gtk from 'gi://Gtk?version=4.0';
import Cairo from 'cairo';
import system from 'system';

Gtk.init();
Gio._promisify(Gio.File.prototype, 'load_contents_async', 'load_contents_finish');

const PanelWidget = GObject.registerClass({
    GTypeName: 'GjsCompatFullStackPanel',
    Properties: {
        'status': GObject.ParamSpec.string(
            'status', 'Status', 'Panel status',
            GObject.ParamFlags.READWRITE | GObject.ParamFlags.CONSTRUCT,
            'booting'
        ),
    },
}, class PanelWidget extends Gtk.Box {
    setup() {
        this._titleLabel = new Gtk.Label({ label: this.status });
        this._refreshBtn = new Gtk.Button({ label: 'Refresh' });
        this.append(this._titleLabel);
        this.append(this._refreshBtn);
        this._binding = this.bind_property(
            'status',
            this._titleLabel,
            'label',
            GObject.BindingFlags.SYNC_CREATE
        );
        this._clicked = 0;
        this._hid = this._refreshBtn.connect('clicked', () => {
            this._clicked += 1;
            this.status = `refreshed:${this._clicked}`;
        });
    }

    clickRefresh() {
        this._refreshBtn.emit('clicked');
    }

    currentLabel() {
        return this._titleLabel.get_label();
    }

    teardown() {
        if (this._hid) {
            this._refreshBtn.disconnect(this._hid);
            this._hid = 0;
        }
        if (this._binding) {
            this._binding.unbind();
            this._binding = null;
        }
    }
});

// 1. GTK 4 widget subclass + property binding + signal
const panel = new PanelWidget({
    orientation: Gtk.Orientation.HORIZONTAL,
    spacing: 6,
});
panel.setup();
const label0 = panel.currentLabel();
panel.clickRefresh();
const label1 = panel.currentLabel();

// 2. Live D-Bus session RPC
const bus = Gio.DBus.session;
const uniqueName = bus.get_unique_name();
const namesReply = bus.call_sync(
    'org.freedesktop.DBus',
    '/org/freedesktop/DBus',
    'org.freedesktop.DBus',
    'ListNames',
    null,
    new GLib.VariantType('(as)'),
    Gio.DBusCallFlags.NONE,
    -1,
    null
);
const [dbusNames] = namesReply.deepUnpack();
const dbusOk = Boolean(uniqueName && dbusNames.includes('org.freedesktop.DBus') && dbusNames.includes(uniqueName));

// 3. Cairo offscreen render
const surface = new Cairo.ImageSurface(Cairo.Format.ARGB32, 32, 24);
const cr = new Cairo.Context(surface);
cr.setSourceRGBA(0.1, 0.5, 0.8, 1.0);
cr.rectangle(0, 0, 32, 24);
cr.fill();
const cairoOk = surface.getWidth() === 32 && surface.getHeight() === 24;

// 4. GLib.Variant structured metadata round-trip
const metaVariant = new GLib.Variant('a{sv}', {
    panel: GLib.Variant.new_string(label1),
    dbus: GLib.Variant.new_boolean(dbusOk),
    width: GLib.Variant.new_int32(surface.getWidth()),
});
const meta = metaVariant.recursiveUnpack();

// 5. Async Gio._promisify read on GLib.MainLoop + GC
const loop = new GLib.MainLoop(null, false);
let hostsHasLocalhost = false;
(async () => {
    const file = Gio.File.new_for_path('/etc/hosts');
    const [bytes] = await file.load_contents_async(null);
    const text = new TextDecoder('utf-8').decode(bytes);
    hostsHasLocalhost = text.includes('localhost');
    loop.quit();
})();
loop.run();

panel.teardown();
system.gc();

print(`gtk4_panel=${label0}->${label1},is_box:${panel instanceof Gtk.Box}`);
print(`dbus_cairo=dbus:${dbusOk},cairo:${cairoOk}`);
print(`variant_async=panel:${meta.panel},dbus:${meta.dbus},width:${meta.width},hosts:${hostsHasLocalhost}`);
