function thrower(v) { throw v; }
try { thrower("plain"); } catch (e) { console.log("caught", e); }
try { null.x; } catch (e) { console.log(e instanceof TypeError, e.name, e.message); }
try { let q = missing + 1; } catch (e) { console.log(e.name, e.message); }
try { const c = 1; c = 2; } catch (e) { console.log(e.message); }
try { early(); let z = 1; function early() { return z; } } catch (e) { console.log(e.name, e.message); }
try { (5)(); } catch (e) { console.log(e.name); }
const order = [];
function f() { try { try { throw new RangeError("deep"); } finally { order.push("inner"); } } catch (e) { order.push(e.message); } finally { order.push("outer"); } return order.join(); }
console.log(f());
try { try { throw 1; } catch (e) { throw e + 1; } finally { console.log("fin"); } } catch (e) { console.log(e); }
function deep(n) { return deep(n + 1) + 1; }
try { deep(0); } catch (e) { console.log(e instanceof RangeError, e.message); }
const err = new Error("boom");
console.log(String(err), err.message, err instanceof Error);
let k = 0; for (; k < 3; k++) { try { if (k === 1) throw k; } catch { console.log("at", k); } }
console.log([1, 2].map((x) => { try { if (x > 1) thrower(x); return x; } catch (e) { return -e; } }).join());
