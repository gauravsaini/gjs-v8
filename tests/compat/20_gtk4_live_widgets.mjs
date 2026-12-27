// 20: Live GTK 4 widget tree, custom Gtk.Box subclass, and clicked signal mutation
import GObject from 'gi://GObject';
import Gtk from 'gi://Gtk?version=4.0';

Gtk.init();

const CounterBox = GObject.registerClass({
    GTypeName: 'GjsCompatGtk4CounterBox',
    Properties: {
        'clicks': GObject.ParamSpec.int(
            'clicks', 'Clicks', 'Button click count',
            GObject.ParamFlags.READWRITE | GObject.ParamFlags.CONSTRUCT,
            0, 1000, 0
        ),
    },
}, class CounterBox extends Gtk.Box {
    buildUi(initialText) {
        this._label = new Gtk.Label({ label: initialText });
        this._button = new Gtk.Button({ label: 'Increment' });
        this.append(this._label);
        this.append(this._button);
        this._clickHandler = this._button.connect('clicked', () => {
            this.clicks = this.clicks + 1;
            this._label.set_label(`count:${this.clicks}`);
        });
    }

    triggerClick() {
        this._button.emit('clicked');
    }

    getLabelText() {
        return this._label.get_label();
    }

    getButtonLabel() {
        return this._button.get_label();
    }

    cleanup() {
        if (this._clickHandler) {
            this._button.disconnect(this._clickHandler);
            this._clickHandler = 0;
        }
    }
});

const box = new CounterBox({
    orientation: Gtk.Orientation.VERTICAL,
    spacing: 8,
});
box.buildUi('count:0');

const firstChild = box.get_first_child();
const lastChild = box.get_last_child();
const treeOk = (firstChild instanceof Gtk.Label) &&
    (lastChild instanceof Gtk.Button) &&
    (firstChild.get_next_sibling() instanceof Gtk.Button);
const parentMatch = (firstChild.get_parent() instanceof CounterBox) &&
    (lastChild.get_parent() instanceof CounterBox) &&
    (firstChild.get_parent().get_spacing() === 8);

const before = box.getLabelText();
box.triggerClick();
const after1 = box.getLabelText();
box.triggerClick();
const after2 = box.getLabelText();
box.cleanup();
box.triggerClick();
const afterCleanup = box.getLabelText();

print(`gtk4_instanceof=${box instanceof CounterBox},${box instanceof Gtk.Box},${box instanceof Gtk.Widget},${box instanceof GObject.Object}`);
print(`gtk4_tree=children:${treeOk},parent:${parentMatch},spacing:${box.get_spacing()},btn:${box.getButtonLabel()}`);
print(`gtk4_clicks=${before}->${after1}->${after2}->${afterCleanup},prop:${box.clicks}`);
