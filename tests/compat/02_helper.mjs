let counter = 0;
export function bump() {
    counter += 1;
    return counter;
}
export const LABEL = 'esm-helper';
export default function combine(a, b) {
    return `${a}+${b}`;
}
