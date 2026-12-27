// 07: GObject.registerClass subclassing with custom GTypeName, Properties, and Signals
import GObject from 'gi://GObject';

const StatusModel = GObject.registerClass({
    GTypeName: 'GjsCompatStatusModel',
    Properties: {
        'label': GObject.ParamSpec.string(
            'label', 'Label', 'Display label',
            GObject.ParamFlags.READWRITE, 'initial'
        ),
        'count': GObject.ParamSpec.int(
            'count', 'Count', 'Counter value',
            GObject.ParamFlags.READWRITE, 0, 1000, 0
        ),
    },
    Signals: {
        'updated': { param_types: [GObject.TYPE_INT] },
    },
}, class StatusModel extends GObject.Object {
    increment(step) {
        this.count = this.count + step;
        this.emit('updated', this.count);
    }
});

const model = new StatusModel({ label: 'ready', count: 3 });
const trace = [];
model.connect('notify::label', () => trace.push(`label:${model.label}`));
model.connect('updated', (_obj, val) => trace.push(`updated:${val}`));

model.label = 'active';
model.increment(4);
model.increment(5);

print(`state=${model.label},${model.count}`);
print(`trace=${trace.join('|')}`);
