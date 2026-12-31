//! The natives of `crypto.subtle` (web/crypto.js) and `node:crypto` (web/node_crypto.js), over thaw-js's engine-free
//! `node_crypto/` code. Same names, arguments and errors as its `node_crypto/mod.rs`.

use crate::host::{num, ret, Scope};
use crate::zlib::{hex_decode, hex_encode};

#[path = "../../thaw-js/src/node_crypto/asym.rs"]
mod asym;
#[path = "../../thaw-js/src/node_crypto/cipher.rs"]
mod cipher;
#[path = "../../thaw-js/src/node_crypto/digest.rs"]
mod digest;
#[path = "../../thaw-js/src/node_crypto/kdf.rs"]
#[allow(dead_code)]
mod kdf;

fn text(scope: Scope, args: &v8::FunctionCallbackArguments, i: i32) -> String {
    args.get(i).to_rust_string_lossy(scope)
}

fn flag(args: &v8::FunctionCallbackArguments, i: i32) -> bool {
    args.get(i).is_true()
}

/// A typed array, or the hex string the JS half sends.
fn bytes(scope: Scope, args: &v8::FunctionCallbackArguments, i: i32) -> Vec<u8> {
    match v8::Local::<v8::ArrayBufferView>::try_from(args.get(i)) {
        Ok(view) => {
            let mut out = vec![0; view.byte_length()];
            view.copy_contents(&mut out);
            out
        }
        Err(_) => hex_decode(&text(scope, args, i)),
    }
}

/// An optional numeric argument (`saltLength`).
fn salt(args: &v8::FunctionCallbackArguments, i: i32) -> Option<i32> {
    let value = v8::Local::<v8::Number>::try_from(args.get(i)).ok()?;
    Some(value.value() as i32)
}

/// The canonical digest name: `SHA-256` -> `sha256`.
fn algorithm(scope: Scope, args: &v8::FunctionCallbackArguments, i: i32) -> String {
    text(scope, args, i).to_ascii_lowercase().replace('-', "")
}

fn throw(scope: Scope, type_error: bool, message: &str) {
    let message = v8::String::new(scope, message).unwrap();
    let error = if type_error {
        v8::Exception::type_error(scope, message)
    } else {
        v8::Exception::error(scope, message)
    };
    scope.throw_exception(error);
}

fn unsupported(scope: Scope, algorithm: &str) {
    throw(
        scope,
        false,
        &format!("Digest method not supported: {algorithm}"),
    );
}

fn text_or_throw(scope: Scope, rv: &mut v8::ReturnValue, result: Result<String, String>) {
    match result {
        Ok(text) => ret(scope, rv, &text),
        Err(message) => throw(scope, false, &message),
    }
}

fn hex_or_throw(scope: Scope, rv: &mut v8::ReturnValue, result: Result<Vec<u8>, String>) {
    text_or_throw(scope, rv, result.map(|b| hex_encode(&b)));
}

fn array_buffer(scope: Scope, rv: &mut v8::ReturnValue, bytes: Vec<u8>) {
    let store = v8::ArrayBuffer::new_backing_store_from_vec(bytes).make_shared();
    rv.set(v8::ArrayBuffer::with_backing_store(scope, &store).into());
}

/// Cipher errors cross as a `!reason` string, which the JS side turns into OpenSSL-style errors.
fn cipher_result(scope: Scope, rv: &mut v8::ReturnValue, result: Result<Vec<u8>, String>) {
    match result {
        Ok(bytes) => array_buffer(scope, rv, bytes),
        Err(reason) => ret(scope, rv, &format!("!{reason}")),
    }
}

pub(crate) fn install(scope: Scope) {
    let global = scope.get_current_context().global(scope);
    crate::host::natives!(scope, global,
        // `crypto.subtle.digest` and websocket.js's accept key; the digest of `data` goes into `out`
        "__thaw_hash" => |s, a, r| {
            let name = text(s, &a, 0);
            let data = bytes(s, &a, 1);
            let Ok(out) = v8::Local::<v8::ArrayBufferView>::try_from(a.get(2)) else { return };
            let Some(sum) = digest::digest_bytes(&name, &data) else { return r.set_bool(false) };
            if out.byte_length() >= sum.len() {
                // SAFETY: the view's bytes are live while the call runs, and `sum` fits in them.
                unsafe { std::ptr::copy_nonoverlapping(sum.as_ptr(), out.data().cast::<u8>(), sum.len()) };
            }
            r.set_bool(true);
        }
        "__thaw_crypto_hash_hex" => |s, a, r| {
            let (name, data) = (algorithm(s, &a, 0), bytes(s, &a, 1));
            match digest::digest_bytes(&name, &data) {
                Some(sum) => ret(s, &mut r, &hex_encode(&sum)),
                None => unsupported(s, &name),
            }
        }
        "__thaw_crypto_hmac_hex" => |s, a, r| {
            let (name, key, data) = (algorithm(s, &a, 0), bytes(s, &a, 1), bytes(s, &a, 2));
            match digest::hmac_bytes(&name, &key, &data) {
                Some(mac) => ret(s, &mut r, &hex_encode(&mac)),
                None => unsupported(s, &name),
            }
        }
        "__thaw_crypto_random_hex" => |s, a, r| {
            let mut out = vec![0; num(s, &a, 0) as usize];
            crate::host::fill_os_random(&mut out);
            array_buffer(s, &mut r, out);
        }
        "__thaw_crypto_pbkdf2_hex" => |s, a, r| {
            let (name, password, salt) = (algorithm(s, &a, 0), bytes(s, &a, 1), bytes(s, &a, 2));
            match kdf::pbkdf2_bytes(&name, &password, &salt, num(s, &a, 3), num(s, &a, 4) as usize) {
                Some(key) => ret(s, &mut r, &hex_encode(&key)),
                None => unsupported(s, &name),
            }
        }
        "__thaw_crypto_scrypt_hex" => |s, a, r| {
            let (password, salt) = (bytes(s, &a, 0), bytes(s, &a, 1));
            let result = kdf::scrypt_bytes(&password, &salt, num(s, &a, 2), num(s, &a, 3), num(s, &a, 4), num(s, &a, 5));
            match result {
                Ok(key) => ret(s, &mut r, &hex_encode(&key)),
                Err(message) => throw(s, true, &message),
            }
        }
        "__thaw_crypto_cipher_hex" => |s, a, r| {
            let name = text(s, &a, 0).to_ascii_lowercase();
            let (key, iv, data) = (bytes(s, &a, 1), bytes(s, &a, 2), bytes(s, &a, 3));
            let result = cipher::sym_block_cipher(name.ends_with("-ecb"), &key, &iv, &data, flag(&a, 4), flag(&a, 5), flag(&a, 6));
            cipher_result(s, &mut r, result);
        }
        "__thaw_crypto_ctr_hex" => |s, a, r| {
            let (key, iv, data) = (bytes(s, &a, 1), bytes(s, &a, 2), bytes(s, &a, 4));
            let offset = a.get(3).number_value(s).unwrap_or(0.0) as usize;
            let result = if flag(&a, 0) {
                cipher::sym_gcm_xor(&key, &iv, offset, &data)
            } else {
                cipher::sym_ctr_xor(&key, &iv, offset, &data, true)
            };
            cipher_result(s, &mut r, result);
        }
        "__thaw_crypto_gcm_tag_hex" => |s, a, r| {
            let (key, iv, aad, data) = (bytes(s, &a, 0), bytes(s, &a, 1), bytes(s, &a, 2), bytes(s, &a, 3));
            let result = cipher::sym_gcm_tag(&key, &iv, &aad, &data);
            cipher_result(s, &mut r, result);
        }
        "__thaw_crypto_import_key_json" => |s, a, r| {
            let (key, passphrase) = (text(s, &a, 0), text(s, &a, 2));
            let json = asym::crypto_import_key_json(&key, flag(&a, 1), &passphrase);
            ret(s, &mut r, &json);
        }
        "__thaw_crypto_asymmetric_sign_hex" => |s, a, r| {
            let (name, pem, data) = (text(s, &a, 0), text(s, &a, 1), bytes(s, &a, 2));
            hex_or_throw(s, &mut r, asym::crypto_asymmetric_sign_hex(&name, &pem, &data));
        }
        "__thaw_crypto_asymmetric_sign_pss_hex" => |s, a, r| {
            let (name, pem, data) = (text(s, &a, 0), text(s, &a, 1), bytes(s, &a, 2));
            hex_or_throw(s, &mut r, asym::crypto_asymmetric_sign_pss_hex(&name, &pem, &data, salt(&a, 3)));
        }
        "__thaw_crypto_asymmetric_verify" => |s, a, r| {
            let (name, pem, data, signature) = (text(s, &a, 0), text(s, &a, 1), bytes(s, &a, 2), bytes(s, &a, 3));
            match asym::crypto_asymmetric_verify(&name, &pem, &data, &signature) {
                Ok(valid) => r.set_bool(valid),
                Err(message) => throw(s, false, &message),
            }
        }
        "__thaw_crypto_asymmetric_verify_pss" => |s, a, r| {
            let (name, pem, data, signature) = (text(s, &a, 0), text(s, &a, 1), bytes(s, &a, 2), bytes(s, &a, 3));
            match asym::crypto_asymmetric_verify_pss(&name, &pem, &data, &signature, salt(&a, 4)) {
                Ok(valid) => r.set_bool(valid),
                Err(message) => throw(s, false, &message),
            }
        }
        "__thaw_crypto_asymmetric_encrypt_hex" => |s, a, r| {
            let (pem, oaep, data) = (text(s, &a, 0), text(s, &a, 1), bytes(s, &a, 2));
            hex_or_throw(s, &mut r, asym::crypto_asymmetric_encrypt_hex(&pem, &oaep, &data));
        }
        "__thaw_crypto_asymmetric_decrypt_hex" => |s, a, r| {
            let (pem, oaep, data) = (text(s, &a, 0), text(s, &a, 1), bytes(s, &a, 2));
            hex_or_throw(s, &mut r, asym::crypto_asymmetric_decrypt_hex(&pem, &oaep, &data));
        }
        "__thaw_crypto_asymmetric_private_encrypt_hex" => |s, a, r| {
            let (pem, data) = (text(s, &a, 0), bytes(s, &a, 1));
            hex_or_throw(s, &mut r, asym::crypto_asymmetric_private_encrypt_hex(&pem, &data));
        }
        "__thaw_crypto_asymmetric_public_decrypt_hex" => |s, a, r| {
            let (pem, data) = (text(s, &a, 0), bytes(s, &a, 1));
            hex_or_throw(s, &mut r, asym::crypto_asymmetric_public_decrypt_hex(&pem, &data));
        }
        "__thaw_crypto_generate_key_pair_json" => |s, a, r| {
            let [kind, arg, exponent, private, public] = [0, 1, 2, 3, 4].map(|i| text(s, &a, i));
            text_or_throw(s, &mut r, asym::crypto_generate_key_pair_json(&kind, &arg, &exponent, &private, &public));
        }
        "__thaw_crypto_diffie_hellman_hex" => |s, a, r| {
            let (private, public) = (text(s, &a, 0), text(s, &a, 1));
            hex_or_throw(s, &mut r, asym::crypto_diffie_hellman_hex(&private, &public));
        }
        "__thaw_crypto_ecdh_generate_keys_hex" => |s, a, r| {
            let curve = text(s, &a, 0);
            text_or_throw(s, &mut r, asym::crypto_ecdh_generate_keys_hex(&curve));
        }
        "__thaw_crypto_ecdh_public_from_private_hex" => |s, a, r| {
            let (curve, private) = (text(s, &a, 0), text(s, &a, 1));
            text_or_throw(s, &mut r, asym::crypto_ecdh_public_from_private_hex(&curve, &private));
        }
        "__thaw_crypto_ecdh_compute_secret_hex" => |s, a, r| {
            let (curve, private, public) = (text(s, &a, 0), text(s, &a, 1), text(s, &a, 2));
            text_or_throw(s, &mut r, asym::crypto_ecdh_compute_secret_hex(&curve, &private, &public));
        }
    );
}
