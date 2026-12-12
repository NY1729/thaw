pub type Symbol = String;

#[derive(Clone, Debug, PartialEq)]
pub enum HirOptionalMask {
    Inline(u64),
    Extended(Box<Vec<u64>>),
}

impl Default for HirOptionalMask {
    fn default() -> Self {
        Self::Inline(0)
    }
}

impl HirOptionalMask {
    pub fn from_bools(optional: &[bool]) -> Self {
        if optional.len() <= u64::BITS as usize {
            let mask = optional
                .iter()
                .enumerate()
                .fold(0u64, |mask, (index, value)| {
                    mask | (u64::from(*value) << index)
                });
            return Self::Inline(mask);
        }
        let mut words = vec![0; optional.len().div_ceil(u64::BITS as usize)];
        for (index, value) in optional.iter().enumerate() {
            if *value {
                words[index / u64::BITS as usize] |= 1u64 << (index % u64::BITS as usize);
            }
        }
        while words.last() == Some(&0) {
            words.pop();
        }
        Self::Extended(Box::new(words))
    }

    pub fn insert(&mut self, index: usize) {
        match self {
            Self::Inline(mask) if index < u64::BITS as usize => *mask |= 1u64 << index,
            Self::Inline(mask) => {
                let mut words = vec![0; index / u64::BITS as usize + 1];
                words[0] = *mask;
                words[index / u64::BITS as usize] |= 1u64 << (index % u64::BITS as usize);
                *self = Self::Extended(Box::new(words));
            }
            Self::Extended(words) => {
                words.resize(words.len().max(index / u64::BITS as usize + 1), 0);
                words[index / u64::BITS as usize] |= 1u64 << (index % u64::BITS as usize);
            }
        }
    }

    pub fn offset_by(&self, offset: usize) -> Self {
        let mut shifted = Self::default();
        let mut next = self.first_at_or_after(0);
        while let Some(index) = next {
            shifted.insert(index + offset);
            next = self.first_at_or_after(index + 1);
        }
        shifted
    }

    pub fn contains(&self, index: usize) -> bool {
        match self {
            Self::Inline(mask) => index < u64::BITS as usize && mask & (1u64 << index) != 0,
            Self::Extended(words) => words
                .get(index / u64::BITS as usize)
                .is_some_and(|word| word & (1u64 << (index % u64::BITS as usize)) != 0),
        }
    }

    pub fn is_empty(&self) -> bool {
        match self {
            Self::Inline(mask) => *mask == 0,
            Self::Extended(words) => words.is_empty(),
        }
    }

    pub fn count(&self) -> u32 {
        match self {
            Self::Inline(mask) => mask.count_ones(),
            Self::Extended(words) => words.iter().map(|word| word.count_ones()).sum(),
        }
    }

    pub fn shifted(&self, offset: usize) -> Self {
        if let Self::Inline(mask) = self {
            return Self::Inline(
                u32::try_from(offset)
                    .ok()
                    .and_then(|offset| mask.checked_shr(offset))
                    .unwrap_or(0),
            );
        }
        let Self::Extended(words) = self else {
            unreachable!()
        };
        let bit_len = words.len() * u64::BITS as usize;
        let optional = (offset..bit_len)
            .map(|index| self.contains(index))
            .collect::<Vec<_>>();
        Self::from_bools(&optional)
    }

    pub fn first_at_or_after(&self, start: usize) -> Option<usize> {
        let bit_len = match self {
            Self::Inline(_) => u64::BITS as usize,
            Self::Extended(words) => words.len() * u64::BITS as usize,
        };
        (start..bit_len).find(|index| self.contains(*index))
    }
}

#[cfg(test)]
mod optional_mask_tests {
    use super::HirOptionalMask;

    #[test]
    fn omission_bits_keep_identity_across_word_boundaries() {
        let mut mask = HirOptionalMask::default();
        mask.insert(0);
        mask.insert(64);
        assert!(mask.contains(0));
        assert!(mask.contains(64));
        assert!(!mask.contains(63));
        let initializer = mask.offset_by(1);
        assert!(initializer.contains(1));
        assert!(initializer.contains(65));
        assert!(!initializer.contains(64));
    }

    #[test]
    fn optional_masks_scale_beyond_one_machine_word() {
        let mut optional = vec![false; 131];
        optional[1] = true;
        optional[64] = true;
        optional[130] = true;
        let mask = HirOptionalMask::from_bools(&optional);

        assert!(mask.contains(1));
        assert!(mask.contains(64));
        assert!(mask.contains(130));
        assert!(!mask.contains(63));
        assert_eq!(mask.count(), 3);
        assert_eq!(mask.first_at_or_after(2), Some(64));

        let shifted = mask.shifted(64);
        assert!(shifted.contains(0));
        assert!(shifted.contains(66));
        assert!(!shifted.contains(1));
    }
}

/// Element kind of a native typed array. The codes are shared with the runtime (`thaw_typed_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypedKind {
    I8 = 1,
    U8Clamped = 2,
    I16 = 3,
    U16 = 4,
    I32 = 5,
    U32 = 6,
    F32 = 7,
    F64 = 8,
    BigI64 = 9,
    BigU64 = 10,
    F16 = 11,
}

impl TypedKind {
    pub fn from_class(name: &str) -> Option<Self> {
        Some(match name {
            "Int8Array" => Self::I8,
            "Uint8ClampedArray" => Self::U8Clamped,
            "Int16Array" => Self::I16,
            "Uint16Array" => Self::U16,
            "Int32Array" => Self::I32,
            "Uint32Array" => Self::U32,
            "Float32Array" => Self::F32,
            "Float64Array" => Self::F64,
            "BigInt64Array" => Self::BigI64,
            "BigUint64Array" => Self::BigU64,
            "Float16Array" => Self::F16,
            _ => return None,
        })
    }

    pub fn from_code(code: f64) -> Option<Self> {
        Some(match code as u8 {
            1 => Self::I8,
            2 => Self::U8Clamped,
            3 => Self::I16,
            4 => Self::U16,
            5 => Self::I32,
            6 => Self::U32,
            7 => Self::F32,
            8 => Self::F64,
            9 => Self::BigI64,
            10 => Self::BigU64,
            11 => Self::F16,
            _ => return None,
        })
    }

    /// `BigInt64Array` / `BigUint64Array`: elements are bigints, not numbers.
    pub fn is_big(self) -> bool {
        matches!(self, Self::BigI64 | Self::BigU64)
    }

    /// The integer kinds `Atomics` accepts (not clamped, float or BigInt).
    pub fn supports_atomics(self) -> bool {
        matches!(
            self,
            Self::I8 | Self::I16 | Self::U16 | Self::I32 | Self::U32 | Self::BigI64 | Self::BigU64
        )
    }

    /// Bytes per element.
    pub fn width(self) -> usize {
        match self {
            Self::I8 | Self::U8Clamped => 1,
            Self::I16 | Self::U16 | Self::F16 => 2,
            Self::I32 | Self::U32 | Self::F32 => 4,
            Self::F64 | Self::BigI64 | Self::BigU64 => 8,
        }
    }

    pub fn code(self) -> f64 {
        f64::from(self as u8)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum HirType {
    F64,
    /// Raw 64-bit integer used by compiler-internal machinery (tags, ids).
    I64,
    /// A JavaScript `bigint`: an arbitrary-precision tagged handle stored in one `i64` word.
    BigInt,
    Bool,
    Undefined,
    Null,
    Void,
    Str,
    Symbol,
    /// Compile-time generic specialization marker; erased to `Str` in HIR bodies.
    StrLiteral(Symbol),
    Json,
    /// A runtime-keyed JSON object whose values share one native type.
    Dictionary(Box<HirType>),
    /// Opaque callable/object value retained by the embedded JavaScript realm.
    JsValue,
    Promise(Box<HirType>),
    Array(Box<HirType>),
    /// A byte buffer (`Buffer` / `Uint8Array`). Physically an
    /// `Array(F64)` -- same `[len][payload]` heap block, same element
    /// load/store, same `.length` -- and every codegen and inference
    /// site that handles `Array(F64)` handles this identically (grep
    /// `HirType::Bytes`). The separate identity is only so method
    /// dispatch can tell `buf.toString("utf8")` (decode) from an array's
    /// `.toString()` (comma-join). Elements are logically `u8`.
    Bytes,
    /// A native element-typed array (`Int32Array`, ...): a `ByteView` whose `len` counts elements. Lowering-time
    /// only (like `Bytes`, erased to `Array(F64)`); element access goes through the `__thaw_typed_*` intrinsics.
    TypedArray(TypedKind),
    /// A native hash-table-backed `Map<K, V>`. `K` must be `F64` or `Str`
    /// (SameValueZero-equal numbers or content-equal strings) -- there is
    /// no reference-identity hashing for object/array keys, since nothing
    /// in the runtime gives heap values a stable identity token to hash.
    Map(Box<HirType>, Box<HirType>),
    /// A non-enumerable weak-keyed map. It shares the native table layout
    /// with `Map`, but remains distinct so WeakMap-only API restrictions are
    /// enforced during lowering.
    WeakMap(Box<HirType>, Box<HirType>),
    /// A native hash-table-backed `Set<T>`, sharing the same `K`
    /// restriction as `Map` (`F64` or `Str`).
    Set(Box<HirType>),
    /// A non-enumerable weak-keyed set; see `WeakMap`.
    WeakSet(Box<HirType>),
    Tuple(Vec<HirType>),
    Object(Vec<(Symbol, HirType)>),
    /// Compiler-private pointer to an immutable native exception descriptor.
    /// It is never interpreted as an Object; checked projections recover the
    /// original owner only after category and static-layout validation.
    NativeException,
    /// Compiler-private pointer to an arena-owned raw non-arrow receiver
    /// payload. The inner type is its declared, storage-canonical receiver.
    NonArrowReceiver(Box<HirType>),
    Function(Vec<HirType>, Box<HirType>),
    /// Native callable with a separate physical `this` parameter. Its value
    /// is still one closure pointer; `signature` describes visible values
    /// (Function or CallableFunction), never the receiver ABI slot.
    FunctionWithThis(Box<HirType>, Box<HirType>),
    // A callable whose fixed prefix can contain omittable slots and can be
    // followed by a packed native rest array. The bit mask is parallel to the
    // fixed parameters and records logical optional/default positions.
    CallableFunction(
        Vec<HirType>,
        HirOptionalMask,
        Option<Box<HirType>>,
        Box<HirType>,
    ),
    /// Public source overloads carried alongside the single physical callable.
    /// This is metadata only: storage and runtime representation follow `physical`.
    OverloadedFunction(Vec<HirType>, Box<HirType>),
    Union(Vec<HirType>),
    /// A back-edge to a class layout that is still being resolved (a self- or
    /// forward-referencing class field such as `next: N | null`). The key names an entry in the
    /// process-wide recursive-layout table (see `register_recursive_layout`). Physically a
    /// pointer, exactly like `Object`; every place that inspects a read value calls `expand`.
    Recursive(Symbol),
    /// A native `T | undefined` value represented as an explicit presence
    /// tag plus a payload. This avoids sentinel collisions with NaN/pointers.
    Optional(Box<HirType>),
    /// A native `T | null` value with the same tagged physical layout as an
    /// optional, but a distinct absence kind for equality/typeof/display.
    Nullable(Box<HirType>),
    /// A native `T | null | undefined` value. Its tag distinguishes a
    /// payload, `null`, and `undefined` without relying on sentinels.
    Nullish(Box<HirType>),
    /// Type inference failed / not yet supported for this expression ->
    /// falls back to the retired engine lane at runtime (see design doc section 3.1).
    Dynamic,
}

/// The ordinary value stored in a `catch` binding. Its member order is also
/// the compact exception tag understood by synchronous and split async
/// catches. Keep the original native owner/Json pointer or live JS handle;
/// display text is a separate channel and must never become identity.
pub fn caught_exception_carrier_type() -> HirType {
    HirType::Union(vec![
        HirType::F64,
        HirType::BigInt,
        HirType::Bool,
        HirType::Str,
        HirType::Undefined,
        HirType::Null,
        HirType::Object(Vec::new()),
        HirType::Json,
        HirType::JsValue,
        HirType::NativeException,
    ])
}

/// Native exception category codes are shared by HIR publication and the
/// runtime's non-assimilating exception descriptor.
pub fn native_exception_tag(ty: &HirType) -> Option<u64> {
    Some(match ty {
        HirType::Symbol => 20,
        HirType::Array(_) => 21,
        HirType::Bytes | HirType::TypedArray(_) => 22,
        HirType::Map(_, _) => 23,
        HirType::WeakMap(_, _) => 24,
        HirType::Set(_) => 25,
        HirType::WeakSet(_) => 26,
        HirType::Tuple(_) => 27,
        HirType::Function(_, _)
        | HirType::FunctionWithThis(_, _)
        | HirType::CallableFunction(..)
        | HirType::OverloadedFunction(_, _) => 28,
        HirType::Promise(_) => 29,
        _ => return None,
    })
}

pub fn native_exception_layout_token(ty: &HirType) -> Option<String> {
    let physical = match ty {
        HirType::OverloadedFunction(_, physical) => physical.as_ref(),
        other => other,
    };
    native_exception_tag(physical).map(|_| format!("{physical:?}"))
}

#[derive(Debug, Clone, PartialEq)]
pub enum HirLit {
    F64(f64),
    I64(i64),
    /// A `bigint` literal as decimal digits (any size).
    BigInt(String),
    Str(String),
    /// A string literal that contains at least one lone UTF-16 surrogate,
    /// stored as WTF-8 bytes (UTF-8 extended to encode unpaired
    /// surrogates as their 3-byte sequence). A Rust `String` cannot hold
    /// a lone surrogate, so such literals need their own representation;
    /// every other string literal (and every identifier / property name /
    /// key) stays `Str`. At codegen time both become the same
    /// NUL-terminated byte buffer; the runtime string functions decode
    /// WTF-8 (of which UTF-8 is a subset), so a `Wtf8` value flows through
    /// `length`/`charCodeAt`/`slice`/... with its surrogates intact.
    Wtf8(Vec<u8>),
    Bool(bool),
    Undefined,
    ArrayHole,
    Null,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Exp,
    BitOr,
    BitXor,
    BitAnd,
    LShift,
    RShift,
    ZeroFillRShift,
    Lt,
    Gt,
    LtEq,
    GtEq,
    EqEqEq,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirParam {
    pub name: Symbol,
    pub ty: HirType,
}

/// Unambiguous private runtime descriptor for an ordered native object layout.
/// A complete expected descriptor is a byte prefix of a wider allocation's
/// descriptor only when every preceding field name and HIR type matches.
pub fn native_object_layout_token(fields: &[(Symbol, HirType)]) -> String {
    use std::fmt::Write;
    // Streams `Debug` text into two FNV-1a hashes: the token is compared byte for byte (and as a prefix
    // per field), never decoded, and a field's type text can be hundreds of KB once a layout whose
    // methods return itself is unrolled, so it is hashed instead of hex-encoded.
    struct Fnv(u64, u64);
    impl Write for Fnv {
        fn write_str(&mut self, text: &str) -> std::fmt::Result {
            for byte in text.bytes() {
                self.0 = (self.0 ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
                self.1 =
                    (self.1 ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3) ^ (self.1 >> 29);
            }
            Ok(())
        }
    }
    // The token passes through a static C string ABI. Hex encoding avoids a
    // user property name containing NUL truncating the trusted layout test.
    let mut token = String::new();
    for (name, ty) in fields {
        let mut canonical = ty.clone();
        canonical_nested(&mut canonical);
        let mut hash = Fnv(0xcbf2_9ce4_8422_2325, 0x8422_2325_cbf2_9ce4);
        let _ = write!(hash, "{canonical:?}");
        let type_name = format!("h{:016x}{:016x}", hash.0, hash.1);
        for part in [name.as_bytes(), type_name.as_bytes()] {
            let _ = write!(token, "{}:", part.len());
            for byte in part {
                let _ = write!(token, "{byte:02x}");
            }
        }
    }
    token
}

/// Whether `name` is one of the built-in error constructors (`Error` and its standard subclasses).
/// The single source of truth for "is this class chain rooted in a built-in error": a user class
/// merely *named* `...Error` is not one.
pub fn is_error_family_name(name: &str) -> bool {
    matches!(
        name,
        "Error"
            | "TypeError"
            | "RangeError"
            | "SyntaxError"
            | "ReferenceError"
            | "EvalError"
            | "URIError"
            | "AggregateError"
            | "SuppressedError"
    )
}

static RECURSIVE_LAYOUTS: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<Symbol, HirType>>,
> = std::sync::OnceLock::new();
static RECURSIVE_KEYS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A fresh, process-unique key for `name`'s recursive layout (the part before `\u{1e}` is the
/// display name), so independent compilations in one process never collide.
pub fn new_recursive_key(name: &str) -> Symbol {
    let id = RECURSIVE_KEYS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("{name}\u{1e}{id}")
}

thread_local! {
    /// The recursive layouts registered by this thread: a build lowers and generates on one thread, while
    /// other builds in the same process (`thaw node-compat` runs cases in parallel) register their own, so
    /// folding a type back into its back-edge only considers layouts of the build at hand.
    static LOCAL_LAYOUT_KEYS: std::cell::RefCell<std::collections::HashSet<Symbol>> =
        std::cell::RefCell::new(std::collections::HashSet::new());
}

pub fn register_recursive_layout(key: &str, layout: HirType) {
    LOCAL_LAYOUT_KEYS.with(|keys| {
        keys.borrow_mut().insert(key.to_string());
    });
    RECURSIVE_LAYOUTS
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .insert(key.to_string(), layout);
}

/// Applies `f` to the registered layout of `key`; returns false when none is registered.
pub fn update_recursive_layout(key: &str, f: impl FnOnce(&mut HirType)) -> bool {
    let mut layouts = RECURSIVE_LAYOUTS
        .get_or_init(Default::default)
        .lock()
        .unwrap();
    match layouts.get_mut(key) {
        Some(layout) => {
            f(layout);
            true
        }
        None => false,
    }
}

/// The key of the registered recursive layout that `ty` is a copy of, possibly unrolled a level or two
/// (an `Object` whose method results are the object inline instead of the back-edge). Cheap: one level
/// is compared shallowly, so it is safe on the megabyte-sized unrolled types.
pub fn recursive_key_for_unrolled(ty: &HirType) -> Option<Symbol> {
    let HirType::Object(fields) = ty else {
        return None;
    };
    // A class instance keeps its own layout (its accessors and brands check it exactly).
    if fields
        .first()
        .is_some_and(|(name, _)| name.starts_with("__thaw_class_identity_"))
    {
        return None;
    }
    // A field that is the same type, or the same kind of type with the same arity (a method whose result
    // is the object itself, inline or as the back-edge).
    fn alike(a: &HirType, b: &HirType) -> bool {
        match (a, b) {
            (HirType::Function(ap, ar), HirType::Function(bp, br)) => {
                ap.len() == bp.len() && self_result(ar) == self_result(br)
            }
            (HirType::Object(a), HirType::Object(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|((an, _), (bn, _))| an == bn)
            }
            _ => a == b || std::mem::discriminant(a) == std::mem::discriminant(b),
        }
    }
    // Whether a result type is an object-like value (the back-edge or an unrolled copy).
    fn self_result(ty: &HirType) -> bool {
        matches!(ty, HirType::Recursive(_) | HirType::Object(_))
    }
    let layouts = RECURSIVE_LAYOUTS
        .get_or_init(Default::default)
        .lock()
        .unwrap();
    // Several instances of one interface register equal layouts under different keys: the choice must
    // not depend on the map's iteration order.
    let local = LOCAL_LAYOUT_KEYS.with(|keys| keys.borrow().clone());
    layouts
        .iter()
        .filter(|(key, _)| local.contains(*key))
        .filter(|(_, layout)| {
            matches!(layout, HirType::Object(layout_fields)
                if layout_fields.len() == fields.len()
                    && layout_fields.iter().zip(fields).all(|((an, at), (bn, bt))| an == bn && alike(at, bt)))
        })
        .map(|(key, _)| key.clone())
        // The newest registration: a build that ran earlier on this thread left its own equal layouts.
        .max_by_key(|key| key.split('\u{1e}').nth(1).and_then(|id| id.parse::<u64>().ok()).unwrap_or(0))
}

/// Replaces every nested copy of a registered recursive layout inside `ty` (an object field or a function
/// parameter or result) by its `Recursive` back-edge. The folded type has the same layout token, but its
/// size no longer grows with every unrolling level, so it is cheap to clone into a lambda parameter.
pub fn fold_unrolled_layouts(ty: &mut HirType) {
    fn fold(ty: &mut HirType) {
        if let Some(key) = recursive_key_for_unrolled(ty) {
            *ty = HirType::Recursive(key);
            return;
        }
        match ty {
            HirType::Object(fields) => fields.iter_mut().for_each(|(_, field)| fold(field)),
            HirType::Function(params, ret) => {
                params.iter_mut().for_each(fold);
                fold(ret);
            }
            _ => {}
        }
    }
    match ty {
        HirType::Object(fields) => fields.iter_mut().for_each(|(_, field)| fold(field)),
        _ => fold(ty),
    }
}

fn recursive_name(key: &str) -> String {
    key.split('\u{1e}').next().unwrap_or(key).to_string()
}

/// `ty` as a layout token sees it when it is a field or another nested type (or the field's own type): a copy
/// of a recursive layout, inline or as its back-edge, is `Recursive(<interface name>)`.
fn canonical_nested(ty: &mut HirType) {
    match ty {
        HirType::Recursive(key) => *key = recursive_name(key),
        // Byte erasure turns `Bytes` into `number[]` before codegen: both spellings are one layout.
        HirType::Bytes => *ty = HirType::Array(Box::new(HirType::F64)),
        HirType::Object(_) => match recursive_key_for_unrolled(ty) {
            Some(key) => *ty = HirType::Recursive(recursive_name(&key)),
            None => canonicalize_for_token(ty),
        },
        _ => canonicalize_for_token(ty),
    }
}

/// Rewrites `ty` into the form a layout token hashes: every nested object that is a copy of a recursive
/// layout (inline or as the back-edge) becomes `Recursive(<interface name>)`, so the same layout gives
/// the same token whether a type holds it unrolled or folded back into its back-edge.
fn canonicalize_for_token(ty: &mut HirType) {
    let child = canonical_nested;
    match ty {
        HirType::Array(inner)
        | HirType::Promise(inner)
        | HirType::Dictionary(inner)
        | HirType::Set(inner)
        | HirType::WeakSet(inner)
        | HirType::Optional(inner)
        | HirType::Nullable(inner)
        | HirType::Nullish(inner)
        | HirType::NonArrowReceiver(inner) => child(inner),
        HirType::Map(key, value) | HirType::WeakMap(key, value) => {
            child(key);
            child(value);
        }
        HirType::Tuple(items) | HirType::Union(items) => items.iter_mut().for_each(child),
        HirType::Object(fields) => fields.iter_mut().for_each(|(_, field)| child(field)),
        HirType::Function(params, ret) => {
            params.iter_mut().for_each(child);
            child(ret);
        }
        HirType::CallableFunction(params, _, rest, ret) => {
            params.iter_mut().for_each(child);
            if let Some(rest) = rest {
                child(rest);
            }
            child(ret);
        }
        HirType::FunctionWithThis(receiver, signature) => {
            child(receiver);
            child(signature);
        }
        HirType::OverloadedFunction(public, physical) => {
            public.iter_mut().for_each(child);
            child(physical);
        }
        _ => {}
    }
}

/// The key of the registered recursive layout equal to `ty` (the whole object type).
pub fn recursive_key_for_layout(ty: &HirType) -> Option<Symbol> {
    let HirType::Object(fields) = ty else {
        return None;
    };
    // Snapshot of the candidates only (same field names): `same_modulo_recursive` expands back-edges,
    // which takes this same lock, and cloning every registered layout at every use is costly.
    let candidates: Vec<(Symbol, HirType)> = RECURSIVE_LAYOUTS
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, layout)| {
            matches!(layout, HirType::Object(layout_fields)
                if layout_fields.len() == fields.len()
                    && layout_fields.iter().zip(fields).all(|((a, _), (b, _))| a == b))
        })
        .map(|(key, layout)| (key.clone(), layout.clone()))
        .collect();
    candidates
        .iter()
        .find(|(_, layout)| layout == ty)
        // The same layout unrolled a level or two (a method result typed with the object inline)
        // shares its helper instead of being unrolled again at every use.
        .or_else(|| {
            candidates
                .iter()
                .find(|(_, layout)| layout.same_modulo_recursive(ty))
        })
        .map(|(key, _)| key.clone())
}

impl HirType {
    /// Whether this is the byte-buffer type (`Buffer` / `Uint8Array` / `ArrayBuffer` / `DataView`). Every check goes
    /// through here so the type can later carry its kind (`Bytes(kind)`) without touching the call sites again.
    pub fn is_bytes(&self) -> bool {
        matches!(self, HirType::Bytes | HirType::TypedArray(_))
    }

    /// Type equality that treats a `Recursive` back-edge and the layout it names as the same type
    /// (`Server` and a `Server` whose `listen` result was unrolled one level are one type). Unrolling is
    /// bounded: past the depth limit the two sides are taken as equal (they were equal down to it).
    pub fn same_modulo_recursive(&self, other: &HirType) -> bool {
        fn same(a: &HirType, b: &HirType, depth: u32) -> bool {
            if a == b || depth > 6 {
                return true;
            }
            match (a, b) {
                (HirType::Recursive(_), _) => {
                    let expanded = a.expand();
                    expanded != *a && same(&expanded, b, depth + 1)
                }
                (_, HirType::Recursive(_)) => same(b, a, depth),
                (HirType::Object(left), HirType::Object(right)) => {
                    left.len() == right.len()
                        && left
                            .iter()
                            .zip(right)
                            .all(|((ln, lt), (rn, rt))| ln == rn && same(lt, rt, depth + 1))
                }
                (HirType::Function(lp, lr), HirType::Function(rp, rr)) => {
                    lp.len() == rp.len()
                        && lp.iter().zip(rp).all(|(l, r)| same(l, r, depth + 1))
                        && same(lr, rr, depth + 1)
                }
                (HirType::Optional(l), HirType::Optional(r))
                | (HirType::Nullable(l), HirType::Nullable(r))
                | (HirType::Nullish(l), HirType::Nullish(r))
                | (HirType::Array(l), HirType::Array(r))
                | (HirType::Promise(l), HirType::Promise(r))
                | (HirType::Dictionary(l), HirType::Dictionary(r)) => same(l, r, depth + 1),
                _ => false,
            }
        }
        same(self, other, 0)
    }

    /// Replaces a `Recursive` back-edge reachable through value wrappers (nullable/optional/
    /// array/tuple/union/promise) by the layout it names. Never descends into an `Object`'s
    /// fields, so it always terminates. Types without a `Recursive` are returned unchanged.
    pub fn expand(&self) -> HirType {
        match self {
            HirType::Recursive(key) => RECURSIVE_LAYOUTS
                .get_or_init(Default::default)
                .lock()
                .unwrap()
                .get(key)
                .cloned()
                .unwrap_or_else(|| self.clone()),
            HirType::Optional(inner) => HirType::Optional(Box::new(inner.expand())),
            HirType::Nullable(inner) => HirType::Nullable(Box::new(inner.expand())),
            HirType::Nullish(inner) => HirType::Nullish(Box::new(inner.expand())),
            HirType::Array(inner) => HirType::Array(Box::new(inner.expand())),
            HirType::Promise(inner) => HirType::Promise(Box::new(inner.expand())),
            HirType::Tuple(items) => HirType::Tuple(items.iter().map(HirType::expand).collect()),
            HirType::Union(items) => HirType::Union(items.iter().map(HirType::expand).collect()),
            other => other.clone(),
        }
    }

    /// Whether a `Recursive` back-edge is reachable through the type, also through function
    /// parameters/results and object fields (`contains_recursive` only looks through value wrappers).
    /// Bounded: past the depth limit the answer is "yes" only if one was already seen.
    pub fn reaches_recursive(&self) -> bool {
        fn reaches(ty: &HirType, depth: u32) -> bool {
            if depth > 8 {
                return false;
            }
            match ty {
                HirType::Recursive(_) => true,
                HirType::Optional(inner)
                | HirType::Nullable(inner)
                | HirType::Nullish(inner)
                | HirType::Array(inner)
                | HirType::Promise(inner) => reaches(inner, depth + 1),
                HirType::Tuple(items) | HirType::Union(items) => {
                    items.iter().any(|item| reaches(item, depth + 1))
                }
                HirType::Object(fields) => {
                    fields.iter().any(|(_, field)| reaches(field, depth + 1))
                }
                HirType::Function(params, ret) => {
                    params.iter().any(|param| reaches(param, depth + 1)) || reaches(ret, depth + 1)
                }
                HirType::CallableFunction(params, _, rest, ret) => {
                    params.iter().any(|param| reaches(param, depth + 1))
                        || rest.as_deref().is_some_and(|rest| reaches(rest, depth + 1))
                        || reaches(ret, depth + 1)
                }
                _ => false,
            }
        }
        reaches(self, 0)
    }

    pub fn contains_recursive(&self) -> bool {
        match self {
            HirType::Recursive(_) => true,
            HirType::Optional(inner)
            | HirType::Nullable(inner)
            | HirType::Nullish(inner)
            | HirType::Array(inner)
            | HirType::Promise(inner) => inner.contains_recursive(),
            HirType::Tuple(items) | HirType::Union(items) => {
                items.iter().any(HirType::contains_recursive)
            }
            _ => false,
        }
    }
}
