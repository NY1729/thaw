const date = /(\d{4})-(\d\d)-(\d\d)/;
const m = date.exec('on 2026-12-27.');
console.log(m[0], m[1], m[3], m.index, m.length, m.input, m.groups);
console.log(date.test('no'), date.source, date.flags, String(date), date);
console.log('a1b22c333'.match(/\d+/g).join(), 'abc'.match(/x/g), 'abc'.match(/b/).index);
console.log('a1b22'.replace(/\d+/g, '<$&>'), 'john smith'.replace(/(\w+) (\w+)/, '$2, $1'), 'x'.replace(/x/, '$$ $1'));
console.log('2026-12'.replace(/(?<y>\d+)-(?<mo>\d+)/, '$<mo>/$<y>'), 'aaa'.replace(/a/g, (c, i) => c + i));
console.log('abc'.replace(/(?:)/g, '-'), 'a.b.c'.replace('.', '$&$&'), 'a-b-c'.replaceAll('-', '+'), 'abab'.replaceAll(/b/g, 'B'));
console.log('a, b,c'.split(/\s*,\s*/).join('|'), 'abc'.split(/(b)/).join('|'), 'abc'.split(/(?:)/u).join('|'), ''.split(/x/).length);
console.log('one two'.search(/two/), 'one'.search('x'));
for (const x of 'k=1; j=2'.matchAll(/(\w)=(\d)/g)) console.log(x[1], x[2], x.index);
const g = /o/g;
console.log(g.test('foo'), g.lastIndex, g.test('foo'), g.lastIndex, g.test('foo'), g.lastIndex);
const y = /a/y;
console.log(y.test('ba'), y.test('ab'), y.lastIndex);
console.log(new RegExp('a.c', 'i').test('ABC'), RegExp('\\d').test('5'), new RegExp(/x/g).flags, new RegExp('a/b').source);
console.log(/^.$/.test('😀'), /^.$/u.test('😀'), /\p{L}+/u.exec('12héllo!')[0], /(x)?y/.exec('y')[1]);
const named = /(?<first>\w+)\s(?<last>\w+)/.exec('a b').groups;
console.log(named.first, named.last);
class Upper {
  [Symbol.replace](s) {
    return s.toUpperCase();
  }
}
console.log('up'.replace(new Upper()));
try {
  new RegExp('(');
} catch (e) {
  console.log(e instanceof SyntaxError);
}
const make = () => /q/g;
console.log(make() === make());
