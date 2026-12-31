// Node's resolve*/reverse take (hostname, options) as promises (length 2), and dns.resolveTlsa(hostname, callback) has length 2;
// the shared wrappers use `arguments`, so set `length` here for dns.promises as well as for dns/promises.
(function () {
  var f = module.exports.resolveTlsa;
  if (typeof f === 'function' && f.length !== 2) Object.defineProperty(f, 'length', { value: 2, configurable: true });
  var P = module.exports.promises;
  if (!P) return;
  ['resolve', 'resolve4', 'resolve6', 'resolveAny', 'resolveCaa', 'resolveCname', 'resolveMx', 'resolveNaptr', 'resolveNs', 'resolvePtr', 'resolveSoa', 'resolveSrv', 'resolveTlsa', 'resolveTxt', 'reverse'].forEach(function (name) {
    if (typeof P[name] === 'function' && P[name].length !== 2) Object.defineProperty(P[name], 'length', { value: 2, configurable: true });
  });
})();
// dns.lookupService and dns.promises.lookupService: reverse lookup of the address plus the service name of the port.
(function () {
  var D = module.exports, P = D.promises;
  // getnameinfo's service name for the common well-known TCP ports (thaw has no /etc/services reader); else the number.
  var SERVICES = { 21: 'ftp', 22: 'ssh', 23: 'telnet', 25: 'smtp', 53: 'domain', 80: 'http', 110: 'pop3', 143: 'imap', 443: 'https', 465: 'submissions', 587: 'submission', 993: 'imaps', 995: 'pop3s' };
  function fail(Type, code, message) { var e = new Type(message); e.code = code; throw e; }
  // Synchronous argument checks; returns the lookup as a promise.
  function start(address, port) {
    var n = Number(port);
    if (!isIP(address)) fail(TypeError, 'ERR_INVALID_ARG_VALUE', "The argument 'address' is invalid. Received '" + String(address) + "'");
    if (!Number.isInteger(n) || n < 0 || n > 65535) fail(RangeError, 'ERR_SOCKET_BAD_PORT', 'Port should be >= 0 and < 65536. Received ' + String(port));
    return P.reverse(address).then(function (names) { return names[0]; }, function () { return address; })
      .then(function (hostname) { return { hostname: hostname, service: SERVICES[n] || String(n) }; });
  }
  D.lookupService = function lookupService(address, port, callback) {
    if (arguments.length !== 3) fail(TypeError, 'ERR_MISSING_ARGS', 'The "address", "port", and "callback" arguments must be specified');
    if (typeof callback !== 'function') fail(TypeError, 'ERR_INVALID_ARG_TYPE', 'The "callback" argument must be of type function');
    start(address, port).then(function (result) { callback(null, result.hostname, result.service); });
    return {};
  };
  if (P) P.lookupService = function lookupService(address, port) {
    if (arguments.length < 2) fail(TypeError, 'ERR_MISSING_ARGS', 'The "address" and "port" arguments must be specified');
    return start(address, port);
  };
})();
