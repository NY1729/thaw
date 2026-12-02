// Node-only gate shim (used by `run.py select`, never by `thaw build`): the AOT shim (../shim/index.ts, copied next to
// this file as base.ts) with the upstream-faithful mustCall family, so eligibility is decided by the test's own
// contract on Node: mustCall(), mustCall(n), `this` forwarding, function name/length, and expectWarning.
import assert from 'assert';
import { inspect } from 'util';
import base from './base.ts';

const mustCallChecks: any[] = [];
const noop = () => {};

function runCallChecks(exitCode: number) {
  if (exitCode !== 0) return;
  const failed = mustCallChecks.filter(function(context: any) {
    if ('minimum' in context) {
      context.messageSegment = `at least ${context.minimum}`;
      return context.actual < context.minimum;
    }
    context.messageSegment = `exactly ${context.exact}`;
    return context.actual !== context.exact;
  });
  failed.forEach(function(context: any) {
    console.log('Mismatched %s function calls. Expected %s, actual %d.',
                context.name, context.messageSegment, context.actual);
    console.log(context.stack.split('\n').slice(2).join('\n'));
  });
  if (failed.length) process.exit(1);
}

function _mustCallInner(fn: any, criteria: any = 1, field: string): any {
  if ((process as any)._exiting)
    throw new Error('Cannot use common.mustCall*() in process exit handler');
  if (typeof fn === 'number') {
    criteria = fn;
    fn = noop;
  } else if (fn === undefined) {
    fn = noop;
  }
  if (typeof criteria !== 'number')
    throw new TypeError(`Invalid ${field} value: ${criteria}`);
  const context: any = { [field]: criteria, actual: 0, stack: inspect(new Error()), name: fn.name || '<anonymous>' };
  if (mustCallChecks.length === 0) process.on('exit', runCallChecks);
  mustCallChecks.push(context);
  const _return = function(this: any, ...a: any[]) {
    context.actual++;
    return Reflect.apply(fn, this, a);
  };
  Object.defineProperties(_return, { length: { value: fn.length }, name: { value: fn.name } });
  return _return;
}

function mustCall(fn?: any, exact?: any): any { return _mustCallInner(fn, exact, 'exact'); }
function mustCallAtLeast(fn?: any, minimum?: any): any { return _mustCallInner(fn, minimum, 'minimum'); }
function mustSucceed(fn?: any, exact?: any): any {
  return mustCall(function(this: any, err: any, ...args: any[]) {
    assert.ifError(err);
    if (typeof fn === 'function') return Reflect.apply(fn, this, args);
  }, exact);
}

function expectsError(validator: any, exact?: any): any {
  return mustCall((...args: any[]) => {
    if (args.length !== 1) assert.fail(`Expected one argument, got ${inspect(args)}`);
    const error = args.pop();
    assert.strictEqual(Object.prototype.propertyIsEnumerable.call(error, 'message'), false);
    assert.throws(() => { throw error; }, validator);
    return true;
  }, exact);
}

let catchWarning: any;
function _expectWarning(name: string, expected: any, code?: any): any {
  if (typeof expected === 'string') {
    expected = [[expected, code]];
  } else if (!Array.isArray(expected)) {
    expected = Object.entries(expected).map(([a, b]) => [b, a]);
  } else if (expected.length !== 0 && !Array.isArray(expected[0])) {
    expected = [[expected[0], expected[1]]];
  }
  if (name === 'DeprecationWarning') expected.forEach(([_, c]: any) => assert(c, expected));
  return mustCall((warning: any) => {
    const [message, c] = expected.shift();
    assert.strictEqual(warning.name, name);
    if (typeof message === 'string') assert.strictEqual(warning.message, message);
    else assert.match(warning.message, message);
    assert.strictEqual(warning.code, c);
  }, expected.length);
}
function expectWarning(nameOrMap: any, expected?: any, code?: any) {
  if (catchWarning === undefined) {
    catchWarning = {};
    process.on('warning', (warning) => {
      if (!catchWarning[warning.name]) {
        throw new TypeError(`"${warning.name}" was triggered without being expected.\n` + inspect(warning));
      }
      catchWarning[warning.name](warning);
    });
  }
  if (typeof nameOrMap === 'string') catchWarning[nameOrMap] = _expectWarning(nameOrMap, expected, code);
  else Object.keys(nameOrMap).forEach((n) => { catchWarning[n] = _expectWarning(n, nameOrMap[n]); });
}

const common: any = { ...base, mustCall, mustCallAtLeast, mustSucceed, expectsError, expectWarning };
export default common;
export const { getArrayBufferViews, getBufferSources, hasIntl, hasCrypto, invalidArgTypeHelper, isDebug, isLinux,
  isMacOS, isWindows, mustNotCall, PIPE, platformTimeout, printSkipMessage, skip, skipIf32Bits,
  allowGlobals } = common;
export { mustCall, mustCallAtLeast, mustSucceed, expectsError, expectWarning };
