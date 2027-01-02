//! HPACK's Huffman code (node:http2), hex in and out. Engine-free: thaw-v8 includes this file too.

use crate::zlib::{hex_decode, hex_encode};

pub(crate) fn huffman_encode(hex: &str) -> Result<String, String> {
    let mut out = Vec::new();
    httlib_huffman::encode(&hex_decode(hex), &mut out).map_err(|e| e.to_string())?;
    Ok(hex_encode(&out))
}

pub(crate) fn huffman_decode(hex: &str) -> Result<String, String> {
    let mut out = Vec::new();
    let speed = httlib_huffman::DecoderSpeed::FourBits;
    httlib_huffman::decode(&hex_decode(hex), &mut out, speed).map_err(|e| e.to_string())?;
    Ok(hex_encode(&out))
}
