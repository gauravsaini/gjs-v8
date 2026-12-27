// 15: GObject instanceof hierarchy, ParamSpec types + CONSTRUCT flags, signal_handler_is_connected
import GObject from 'gi://GObject';
import Gio from 'gi://Gio';

const act = new Gio.SimpleAction({ name: 'hierarchy-check', enabled: true });
print(`gi_instanceof=${act instanceof Gio.SimpleAction},${act instanceof GObject.Object}`);

const PanelConfig = GObject.registerClass({
    GTypeName: 'GjsCompatPanelConfig',
    Properties: {
        'width': GObject.ParamSpec.int(
            'width', 'Width', 'Panel width',
            GObject.ParamFlags.READWRITE | GObject.ParamFlags.CONSTRUCT,
            0, 4096, 240
        ),
        'visible': GObject.ParamSpec.boolean(
            'visible', 'Visible', 'Panel visibility',
            GObject.ParamFlags.READWRITE | GObject.ParamFlags.CONSTRUCT,
            true
        ),
        'title': GObject.ParamSpec.string(
            'title', 'Title', 'Panel title',
            GObject.ParamFlags.READWRITE | GObject.ParamFlags.CONSTRUCT,
            'default-panel'
        ),
        'opacity': GObject.ParamSpec.double(
            'opacity', 'Opacity', 'Panel opacity',
            GObject.ParamFlags.READWRITE | GObject.ParamFlags.CONSTRUCT,
            0.0, 1.0, 0.75
        ),
    },
    Signals: {
        'applied': { param_types: [GObject.TYPE_STRING] },
    },
}, class PanelConfig extends GObject.Object {
    apply(tag) {
        this.emit('applied', tag);
    }
});

const defCfg = new PanelConfig();
const customCfg = new PanelConfig({ width: 320, visible: false, title: 'dock', opacity: 0.5 });

print(`sub_instanceof=${customCfg instanceof PanelConfig},${customCfg instanceof GObject.Object}`);
print(`defaults=${defCfg.width},${defCfg.visible},${defCfg.title},${defCfg.opacity}`);
print(`custom=${customCfg.width},${customCfg.visible},${customCfg.title},${customCfg.opacity}`);

const events = [];
const hid = customCfg.connect('applied', (_obj, tag) => events.push(tag));
const connBefore = GObject.signal_handler_is_connected(customCfg, hid);
customCfg.apply('v1');
customCfg.disconnect(hid);
const connAfter = GObject.signal_handler_is_connected(customCfg, hid);
customCfg.apply('v2');

print(`signal_connected=${connBefore},${connAfter},events=${events.join('|')}`);
