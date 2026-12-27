// 13: GLib.Variant construction, deepUnpack()/recursiveUnpack(), and stateful Gio.SimpleAction
import GLib from 'gi://GLib';
import Gio from 'gi://Gio';

const vStr = new GLib.Variant('s', 'hello');
const vBool = GLib.Variant.new_boolean(true);
const vStr2 = GLib.Variant.new_string('world');
const vInt = GLib.Variant.new_int32(42);
const vStrv = new GLib.Variant('as', ['gnome', 'shell']);
const vDict = new GLib.Variant('a{sv}', {
    name: new GLib.Variant('s', 'gjs-v8'),
    count: new GLib.Variant('i', 7),
    ok: new GLib.Variant('b', true),
});

const deepDict = vDict.deepUnpack();
const recDict = vDict.recursiveUnpack();
print(`primitives=${vStr.deepUnpack()},${vBool.deepUnpack()},${vStr2.deepUnpack()},${vInt.deepUnpack()}`);
print(`strv=${vStrv.deepUnpack().join('+')}`);
print(`type=${vStr.get_type_string()},eq=${vStr.equal(new GLib.Variant('s', 'hello'))}`);
print(`deep=${deepDict.name.unpack()}:${deepDict.count.unpack()}:${deepDict.ok.unpack()}`);
print(`recursive=${recDict.name}:${recDict.count}:${recDict.ok}`);

const action = Gio.SimpleAction.new_stateful(
    'dark-mode',
    null,
    GLib.Variant.new_boolean(false)
);
const trace = [];
const hid = action.connect('change-state', (act, value) => {
    trace.push(`change:${value.deepUnpack()}`);
    act.set_state(value);
});

trace.push(`init:${action.get_state().deepUnpack()}`);
action.change_state(GLib.Variant.new_boolean(true));
trace.push(`after1:${action.get_state().deepUnpack()}`);
action.change_state(GLib.Variant.new_boolean(false));
trace.push(`after2:${action.get_state().deepUnpack()}`);
action.disconnect(hid);

print(`stateful=${trace.join('|')}`);
