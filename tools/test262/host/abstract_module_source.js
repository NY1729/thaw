// %AbstractModuleSource% as `$262.AbstractModuleSource` (the intrinsic is only reachable through source-phase module
// objects, which this host does not have): the constructor throws, the prototype has the @@toStringTag getter.
(function () {
  var AbstractModuleSource = function AbstractModuleSource() { throw new TypeError('AbstractModuleSource is not a constructor'); };
  Object.defineProperty(AbstractModuleSource, 'name', { value: 'AbstractModuleSource', configurable: true });
  Object.defineProperty(AbstractModuleSource, 'length', { value: 0, configurable: true });
  var proto = {};
  Object.defineProperty(proto, 'constructor', { value: AbstractModuleSource, writable: true, configurable: true });
  Object.defineProperty(proto, Symbol.toStringTag, { get: Object.getOwnPropertyDescriptor({ get [Symbol.toStringTag]() { return undefined; } }, Symbol.toStringTag).get, enumerable: false, configurable: true });
  Object.defineProperty(AbstractModuleSource, 'prototype', { value: proto, writable: false, enumerable: false, configurable: false });
  return AbstractModuleSource;
})()
