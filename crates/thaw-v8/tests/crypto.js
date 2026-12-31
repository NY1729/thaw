// node:crypto and Web Crypto on V8. crypto.expected is what `node` prints for the same calls:
//   node -e 'require("./crypto.js"); setTimeout(() => console.log(report()), 500)'
const c = globalThis.__thaw_crypto_module || require('node:crypto');
const out = [];
const log = (...v) => out.push(v.join(' '));
globalThis.report = () => out.join('\n');
for (const name of ['md5', 'sha1', 'SHA-256', 'sha384', 'sha512', 'sha3-256', 'ripemd160']) {
  log(name, c.createHash(name).update('thaw').update(Buffer.from([1, 2])).digest('hex'));
}
log('hmac', c.createHmac('sha256', 'key').update('data').digest('base64'));
log('pbkdf2', c.pbkdf2Sync('pw', 'salt', 2, 24, 'sha256').toString('hex'));
log('scrypt', c.scryptSync('pw', 'salt', 24, { N: 16 }).toString('hex'));
const key = Buffer.alloc(32, 1), iv = Buffer.alloc(16, 2);
for (const mode of ['aes-256-cbc', 'aes-256-ecb', 'aes-256-ctr', 'aes-256-gcm']) {
  const ivOf = mode.endsWith('ecb') ? null : mode.endsWith('gcm') ? iv.subarray(0, 12) : iv;
  const enc = c.createCipheriv(mode, key, ivOf);
  const data = Buffer.concat([enc.update('secret message, longer than a block'), enc.final()]);
  const tag = mode.endsWith('gcm') ? enc.getAuthTag() : null;
  const dec = c.createDecipheriv(mode, key, ivOf);
  if (tag) dec.setAuthTag(tag);
  log(mode, data.toString('hex'), tag ? tag.toString('hex') : '', Buffer.concat([dec.update(data), dec.final()]).toString());
}
for (const [type, options, digest] of [['rsa', { modulusLength: 2048 }, 'sha256'], ['ec', { namedCurve: 'P-256' }, 'sha256'], ['ed25519', {}, null], ['ed448', {}, null]]) {
  const pair = c.generateKeyPairSync(type, options);
  const signature = c.sign(digest, Buffer.from('m'), pair.privateKey);
  log(type, pair.publicKey.asymmetricKeyType, c.verify(digest, Buffer.from('m'), pair.publicKey, signature), c.verify(digest, Buffer.from('n'), pair.publicKey, signature));
  if (type === 'rsa') {
    const pss = { key: pair.privateKey, padding: c.constants.RSA_PKCS1_PSS_PADDING, saltLength: 32 };
    log('pss', c.verify(digest, Buffer.from('m'), { ...pss, key: pair.publicKey }, c.sign(digest, Buffer.from('m'), pss)));
    log('oaep', c.privateDecrypt(pair.privateKey, c.publicEncrypt(pair.publicKey, Buffer.from('boxed'))).toString());
    log('private', c.publicDecrypt(pair.publicKey, c.privateEncrypt(pair.privateKey, Buffer.from('signed'))).toString());
  }
}
const a = c.generateKeyPairSync('x25519'), b = c.generateKeyPairSync('x25519');
log('x25519', c.diffieHellman({ privateKey: a.privateKey, publicKey: b.publicKey }).equals(c.diffieHellman({ privateKey: b.privateKey, publicKey: a.publicKey })));
const e = c.createECDH('secp384r1'), f = c.createECDH('secp384r1');
e.generateKeys(); f.generateKeys();
log('ecdh', e.computeSecret(f.getPublicKey()).equals(f.computeSecret(e.getPublicKey())));
log('random', c.randomBytes(7).length, /^[0-9a-f-]{36}$/.test(c.randomUUID()), c.randomInt(5, 6), crypto.getRandomValues(new Uint32Array(3)).length, /^.{14}4/.test(crypto.randomUUID()));
try { c.createHash('nope'); } catch (error) { log(error.message); }
(async () => {
  const bytes = new TextEncoder().encode('thaw');
  const hex = (v) => Buffer.from(v).toString('hex');
  log('subtle', hex(await crypto.subtle.digest('SHA-256', bytes)));
  const mac = await crypto.subtle.importKey('raw', bytes, { name: 'HMAC', hash: 'SHA-256' }, false, ['sign']);
  log('subtle hmac', hex(await crypto.subtle.sign('HMAC', mac, bytes)));
  const base = await crypto.subtle.importKey('raw', bytes, 'PBKDF2', false, ['deriveBits']);
  log('subtle pbkdf2', hex(await crypto.subtle.deriveBits({ name: 'PBKDF2', hash: 'SHA-256', salt: bytes, iterations: 2 }, base, 128)));
})();
