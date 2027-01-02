/// Largest decompressed size accepted for a gzip payload (`bundle.js.gz`, native tarballs);
/// a gzip bomb fails here instead of exhausting memory or disk.
const MAX_DECOMPRESSED_BYTES: u64 = 64 * 1024 * 1024;

/// Gzip-decodes `source`, erroring once more than `MAX_DECOMPRESSED_BYTES` come out.
fn gzip_size_capped<R: Read>(source: R) -> impl Read {
    struct Capped<R> {
        inner: R,
        remaining: u64,
    }
    impl<R: Read> Read for Capped<R> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let read = self.inner.read(buf)?;
            self.remaining = self.remaining.checked_sub(read as u64).ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("decompressed size exceeds {MAX_DECOMPRESSED_BYTES} bytes"),
                )
            })?;
            Ok(read)
        }
    }
    Capped {
        inner: flate2::read::GzDecoder::new(source),
        remaining: MAX_DECOMPRESSED_BYTES,
    }
}

/// A package resolved from a local registry directory. `native_lib`,
/// `native_addon`, and `bundle_js` are independent runtime backends.
#[derive(Debug)]
pub struct ResolvedPackage {
    pub name: String,
    pub dts_source: String,
    /// Exact installed declaration file read into `dts_source`; generated builtins have none.
    pub dts_path: Option<PathBuf>,
    pub native_lib: Option<PathBuf>,
    /// A synchronous Node-API addon loaded through thaw-napi. Kept separate
    /// from `native_lib` because `.node` uses N-API handles, not the Fast-path
    /// C layout.
    pub native_addon: Option<PathBuf>,
    pub native_dependencies: Vec<PathBuf>,
    pub platform_executable: Option<PathBuf>,
    pub bundle_js: Option<String>,
    /// Environment defaults this package needs at run time (`runtime-env.json`), already applied
    /// as a prelude of `bundle_js`; kept for inspection. `$self` is this executable.
    pub runtime_env: BTreeMap<String, String>,
    /// The version `add` recorded in `version.txt`, if this package went
    /// through `add` (rather than hand-curation, or an `add` run before
    /// this field existed) -- see `AddedPackage::resolved_version`.
    pub version: Option<String>,
    /// Every *other* real npm package `add` folded into `bundle.js`,
    /// mapped to its resolved version, read back from the package's root
    /// `lock.json` or its indexed export instances. Duplicate
    /// installed names use node_modules-relative locator keys; unique names
    /// retain their historical keys. See
    /// `AddedPackage::dependency_versions`. `None` if there's no
    /// version metadata (a single-file package with no dependencies never
    /// gets a lock; nor does a hand-curated or pre-lock package).
    pub dependency_versions: Option<BTreeMap<String, String>>,
}

/// Resolves `name` against `registry_dir/<name>/`. Fails only if
/// `package.d.ts` is missing or unreadable -- that's the one required
/// file, since a package with neither a native lib nor a bundle would
/// have nothing for thaw-bridge's shim to call.
pub fn resolve(registry_dir: &Path, name: &str) -> Result<ResolvedPackage, String> {
    let (package, subpath) = split_bare_spec(name);
    validate_installed_package_name(package)?;
    let package_root = registry_dir.join(package);
    let mut dir = package_root.clone();
    if let Some(subpath) = subpath {
        validate_export_subpath(subpath)?;
        dir = dir.join("subpaths").join(subpath);
    }

    let dts_path = dir.join("package.d.ts");
    let dts_source = fs::read_to_string(&dts_path).map_err(|e| {
        format!(
            "registry package `{name}`: failed to read `{}`: {e}",
            dts_path.display()
        )
    })?;

    let native_lib_path = dir.join("native.a");
    let native_lib = native_lib_path.is_file().then_some(native_lib_path);
    let native_addon_path = dir.join("native.node");
    let native_addon = native_addon_path.is_file().then_some(native_addon_path);
    let platform_executable_path = dir.join("platform-executable");
    let platform_executable = platform_executable_path
        .is_file()
        .then_some(platform_executable_path);
    let mut native_dependencies = fs::read_dir(dir.join("native-dependencies"))
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .collect::<Vec<_>>();
    native_dependencies.sort();

    let bundle_js_path = dir.join("bundle.js");
    let compressed_bundle_path = dir.join("bundle.js.gz");
    let bundle_js = if bundle_js_path.is_file() {
        Some(fs::read_to_string(&bundle_js_path).map_err(|e| {
            format!(
                "registry package `{name}`: failed to read `{}`: {e}",
                bundle_js_path.display()
            )
        })?)
    } else if compressed_bundle_path.is_file() {
        let file = fs::File::open(&compressed_bundle_path).map_err(|error| {
            format!(
                "registry package `{name}`: failed to read `{}`: {error}",
                compressed_bundle_path.display()
            )
        })?;
        let mut source = String::new();
        gzip_size_capped(file)
            .read_to_string(&mut source)
            .map_err(|error| {
                format!(
                    "registry package `{name}`: failed to decompress `{}`: {error}",
                    compressed_bundle_path.display()
                )
            })?;
        Some(source)
    } else {
        None
    };

    let runtime_env: BTreeMap<String, String> = match fs::read_to_string(package_root.join("runtime-env.json")) {
        Ok(source) => serde_json::from_str(&source)
            .map_err(|error| format!("registry package `{name}`: malformed `runtime-env.json`: {error}"))?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
        Err(error) => return Err(format!("registry package `{name}`: failed to read `runtime-env.json`: {error}")),
    };
    // ponytail: the defaults ride on the package's bundle, so a native-only package without a bundle
    // runs no JS to apply them; give such packages a prelude-only bundle if one ever needs this.
    let bundle_js = match bundle_js {
        Some(source) if !runtime_env.is_empty() => Some(format!("{}{source}", runtime_env_prelude(&runtime_env))),
        other => other,
    };

    let version = match fs::read_to_string(dir.join("version.txt")) {
        Ok(source) => Some(source.trim().to_string()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(format!("registry package `{name}`: failed to read `version.txt`: {error}")),
    };

    let legacy_lock = || -> Result<Option<BTreeMap<String, String>>, String> {
        match fs::read_to_string(dir.join("lock.json")) {
            Ok(source) => serde_json::from_str(&source)
                .map(Some)
                .map_err(|error| format!("registry package `{name}`: malformed `lock.json`: {error}")),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(format!("registry package `{name}`: failed to read `lock.json`: {error}")),
        }
    };
    let dependency_versions = if let Some(subpath) = subpath {
        match fs::symlink_metadata(package_root.join("instances.json")) {
            Ok(_) => {
                let index = read_instance_index(&package_root)?;
                let records = index.exports.get(subpath).ok_or_else(|| {
                    format!("registry package `{name}` has no recorded version instances; re-register it")
                })?;
                let versions = project_package_versions(instance_versions(records, &package_root.join("instances.json"))?)?;
                (versions.len() > 1).then_some(versions)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => legacy_lock()?,
            Err(error) => return Err(format!("cannot inspect registry package `{name}` instance index: {error}")),
        }
    } else {
        legacy_lock()?
    };

    Ok(ResolvedPackage {
        name: name.to_string(),
        dts_source,
        dts_path: Some(dts_path),
        native_lib,
        native_addon,
        native_dependencies,
        platform_executable,
        bundle_js,
        runtime_env,
        version,
        dependency_versions,
    })
}

/// JavaScript that gives each environment variable a default unless the process already sets it;
/// `$self` expands to this executable (it embeds the package's native addons).
fn runtime_env_prelude(env: &BTreeMap<String, String>) -> String {
    let defaults = serde_json::to_string(env).unwrap_or_else(|_| "{}".to_string());
    format!(
        "(function(defaults) {{ var env = globalThis.process.env, self = globalThis.process.execPath; \
         Object.keys(defaults).forEach(function(key) {{ if (env[key] === undefined) env[key] = defaults[key].split('$self').join(self); }}); }})({defaults});\n"
    )
}

/// `import fs from "fs"` means the same module as `"node:fs"`, and so does a bare `events`
/// (the builtin wins over the npm `events` package, as in Node). `path` already resolves
/// bare and `test` is only a builtin with its `node:` prefix, so they are left alone.
/// Returns the prefixed specifier for any other bare builtin.
pub fn bare_node_builtin_specifier(specifier: &str) -> Option<String> {
    if specifier.starts_with("path") || matches!(specifier, "test" | "test/reporters") {
        return None;
    }
    let names: Vec<String> = serde_json::from_str(NODE_BUILTIN_MODULES_JSON).ok()?;
    names
        .iter()
        .any(|name| name == specifier)
        .then(|| format!("node:{specifier}"))
}

/// The thaw-js bundle text of builtin `specifier` plus `extras` (builtin names, no `node:`) as factories.
pub fn builtin_bundle_with(specifier: &str, extras: &[&str]) -> Result<String, String> {
    let name = specifier.strip_prefix("node:").unwrap_or(specifier);
    bundle_builtin_module_with(name, extras)
}

/// Resolves the deliberately small built-in surface exposed to user imports.
/// The implementation is the same CommonJS polyfill already used while
/// bundling npm dependencies, paired with a Thaw-friendly declaration whose
/// fallback functions accept the existing JSON positional-argument array.
pub fn resolve_builtin(specifier: &str) -> Result<ResolvedPackage, String> {
    let name = specifier.strip_prefix("node:").unwrap_or(specifier);
    let dts_source = match name {
        "util" | "sys" => {
            "export declare function inspect(value: Json, options?: Json): string;\nexport declare namespace inspect { const custom: symbol; const defaultOptions: any; }\nexport declare function format(value: Json, ...args__length_0: Json[]): string;\nexport declare function formatWithOptions(...__length_1: any[]): any;\nexport declare function inherits(...__length_2: any[]): void;\nexport declare function promisify(callback: (...args: any[]) => void): JsValue;\nexport declare function callbackify(callback: () => Promise<any>): (callback: (error: JsValue, value: any) => void) => void;\nexport declare function callbackify(callback: (arg: any) => Promise<any>): (arg: any, callback: (error: JsValue, value: any) => void) => void;\nexport declare function callbackify(callback: (first: any, second: any) => Promise<any>): (first: any, second: any, callback: (error: JsValue, value: any) => void) => void;\nexport declare function deprecate(fn: JsValue, message: string, code__length_4?: any): JsValue;\nexport declare function isDeepStrictEqual(left: Json, right: Json): boolean;\nexport declare function styleText(format: Json, text: string | JsValue, ...rest: any[]): string;\nexport declare function debuglog(section: string, callback?: any): any;\nexport declare function getSystemErrorName(code: number): string;\nexport declare function getSystemErrorMap(): any;\nexport declare function isArray(value: Json): boolean;\nexport declare namespace types { function isAnyArrayBuffer(value: JsValue): boolean; function isArrayBuffer(value: JsValue): boolean; function isArrayBufferView(value: JsValue): boolean; function isAsyncFunction(value: JsValue): boolean; function isBigInt64Array(value: JsValue): boolean; function isBigUint64Array(value: JsValue): boolean; function isBooleanObject(value: JsValue): boolean; function isBoxedPrimitive(value: JsValue): boolean; function isDataView(value: JsValue): boolean; function isDate(value: JsValue): boolean; function isExternal(value: JsValue): boolean; function isFloat16Array(value: JsValue): boolean; function isFloat32Array(value: JsValue): boolean; function isFloat64Array(value: JsValue): boolean; function isGeneratorFunction(value: JsValue): boolean; function isGeneratorObject(value: JsValue): boolean; function isInt8Array(value: JsValue): boolean; function isInt16Array(value: JsValue): boolean; function isInt32Array(value: JsValue): boolean; function isMap(value: JsValue): boolean; function isMapIterator(value: JsValue): boolean; function isModuleNamespaceObject(value: JsValue): boolean; function isNativeError(value: JsValue): boolean; function isNumberObject(value: JsValue): boolean; function isPromise(value: JsValue): boolean; function isProxy(value: JsValue): boolean; function isRegExp(value: JsValue): boolean; function isSet(value: JsValue): boolean; function isSetIterator(value: JsValue): boolean; function isSharedArrayBuffer(value: JsValue): boolean; function isStringObject(value: JsValue): boolean; function isSymbolObject(value: JsValue): boolean; function isTypedArray(value: JsValue): boolean; function isUint8Array(value: JsValue): boolean; function isUint8ClampedArray(value: JsValue): boolean; function isUint16Array(value: JsValue): boolean; function isUint32Array(value: JsValue): boolean; function isWeakMap(value: JsValue): boolean; function isWeakSet(value: JsValue): boolean; function isKeyObject(value: JsValue): boolean; function isCryptoKey(value: JsValue): boolean; }\nexport declare function stripVTControlCharacters(value: string | JsValue): string;\nexport declare function toUSVString(...__length_1: any[]): any;\nexport declare function parseArgs(...argsArray: any[]): any;\nexport declare const TextEncoder: any;\nexport declare const TextDecoder: any;\nexport declare class MIMEParams { constructor(); delete(name: string): void; get(name: string): string | null; has(name: string): boolean; set(name: string, value: string): void; entries(): any; keys(): any; values(): any; toString(): string; toJSON(): string; }\nexport declare class MIMEType { constructor(input: string); type: string; subtype: string; readonly essence: string; readonly params: MIMEParams; toString(): string; toJSON(): string; }\n"
        }
        "util/types" => {
            "export declare function isAnyArrayBuffer(value__length_0: JsValue): boolean;\nexport declare function isArrayBuffer(value__length_0: JsValue): boolean;\nexport declare function isArrayBufferView(value: JsValue): boolean;\nexport declare function isBigIntObject(value__length_0: JsValue): boolean;\nexport declare function isAsyncFunction(value__length_0: JsValue): boolean;\nexport declare function isBigInt64Array(value: JsValue): boolean;\nexport declare function isBigUint64Array(value: JsValue): boolean;\nexport declare function isBooleanObject(value__length_0: JsValue): boolean;\nexport declare function isBoxedPrimitive(value__length_0: JsValue): boolean;\nexport declare function isDataView(value__length_0: JsValue): boolean;\nexport declare function isDate(value__length_0: JsValue): boolean;\nexport declare function isExternal(value__length_0: JsValue): boolean;\nexport declare function isFloat16Array(value: JsValue): boolean;\nexport declare function isFloat32Array(value: JsValue): boolean;\nexport declare function isFloat64Array(value: JsValue): boolean;\nexport declare function isGeneratorFunction(value__length_0: JsValue): boolean;\nexport declare function isGeneratorObject(value__length_0: JsValue): boolean;\nexport declare function isInt8Array(value: JsValue): boolean;\nexport declare function isInt16Array(value: JsValue): boolean;\nexport declare function isInt32Array(value: JsValue): boolean;\nexport declare function isMap(value__length_0: JsValue): boolean;\nexport declare function isMapIterator(value__length_0: JsValue): boolean;\nexport declare function isModuleNamespaceObject(value__length_0: JsValue): boolean;\nexport declare function isNativeError(value__length_0: JsValue): boolean;\nexport declare function isNumberObject(value__length_0: JsValue): boolean;\nexport declare function isPromise(value__length_0: JsValue): boolean;\nexport declare function isProxy(value__length_0: JsValue): boolean;\nexport declare function isRegExp(value__length_0: JsValue): boolean;\nexport declare function isSet(value__length_0: JsValue): boolean;\nexport declare function isSetIterator(value__length_0: JsValue): boolean;\nexport declare function isSharedArrayBuffer(value__length_0: JsValue): boolean;\nexport declare function isStringObject(value__length_0: JsValue): boolean;\nexport declare function isSymbolObject(value__length_0: JsValue): boolean;\nexport declare function isTypedArray(value: JsValue): boolean;\nexport declare function isUint8Array(value: JsValue): boolean;\nexport declare function isUint8ClampedArray(value: JsValue): boolean;\nexport declare function isUint16Array(value: JsValue): boolean;\nexport declare function isUint32Array(value: JsValue): boolean;\nexport declare function isWeakMap(value__length_0: JsValue): boolean;\nexport declare function isWeakSet(value__length_0: JsValue): boolean;\nexport declare function isKeyObject(value: JsValue): boolean;\nexport declare function isCryptoKey(value: JsValue): boolean;\n"
        }
        "path" | "path/posix" | "path/win32" => {
            "export interface ParsedPath { root: string; dir: string; base: string; ext: string; name: string; }\nexport declare function resolve(...paths: (string | JsValue)[]): string;\nexport declare function join(...paths: (string | JsValue)[]): string;\nexport declare function dirname(path: string | JsValue): string;\nexport declare function basename(path: string | JsValue, suffix?: string | JsValue): string;\nexport declare function extname(path: string | JsValue): string;\nexport declare function normalize(path: string | JsValue): string;\nexport declare function relative(from: string | JsValue, to: string | JsValue): string;\nexport declare function isAbsolute(path: string | JsValue): boolean;\nexport declare function parse(path: string | JsValue): ParsedPath;\nexport declare function format(pathObject: JsValue): string;\nexport declare function toNamespacedPath(path: any): any;\nexport declare const sep: string;\nexport declare const delimiter: string;\nexport declare const posix: any;\nexport declare const win32: any;\n"
        }
        "process" => {
            "export declare const argv: string[];\nexport declare const connected: boolean;\nexport declare function cwd(): string;\nexport declare function chdir(directory: string): void;\nexport declare function disconnect(): void;\nexport declare function exit(code?: number): never;\nexport declare function uptime(): number;\nexport declare function hrtime(time?: any): any;\nexport declare function memoryUsage(): any;\nexport declare function cpuUsage(previousValue?: any): any;\nexport declare function emitWarning(warning: any, options?: any, a2?: any, a3?: any): void;\n"
        }
        "domain" => {
            "export declare const active: any;\nexport declare class Domain { constructor(); on(event: string, listener: (error: JsValue) => void): Domain; run(callback: () => void): void; enter(): Domain; exit(): Domain; add(emitter: JsValue): Domain; remove(emitter: JsValue): Domain; }\nexport declare function create(): Domain;\nexport declare function createDomain(): Domain;\n"
        }
        "trace_events" => {
            "export declare class Tracing { enabled: boolean; enable(): void; disable(): void; }\nexport declare function createTracing(options: any): Tracing;\nexport declare function getEnabledCategories(): string | undefined;\n"
        }
        "inspector" => {
            "export declare class Session { constructor(); connect(): void; connectToMainThread(): void; disconnect(): void; post(method: string, params: any, callback: (error: Json | null, result: JsValue) => void): void; }\nexport declare function open(port?: any, host?: any, wait?: any, ...rest: any[]): any;\nexport declare function close(...argsArray: any[]): void;\nexport declare function url(...argsArray: any[]): any;\nexport declare function waitForDebugger(...argsArray: any[]): void;\nexport declare const Network: any;\nexport declare const NetworkResources: any;\n"
        }
        "inspector/promises" => {
            "export declare class Session { constructor(); connect(): void; connectToMainThread(): void; disconnect(): void; post(method: string, params?: any): Promise<JsValue>; }\nexport declare function open(port?: any, host?: any, wait?: any, ...rest: any[]): any;\nexport declare function close(...argsArray: any[]): void;\nexport declare function url(...argsArray: any[]): any;\nexport declare function waitForDebugger(...argsArray: any[]): void;\nexport declare const Network: any;\nexport declare const NetworkResources: any;\n"
        }
        "repl" => {
            "export declare const REPLServer: any;\nexport declare const Recoverable: any;\nexport declare const REPL_MODE_SLOPPY: any;\nexport declare const REPL_MODE_STRICT: any;\nexport declare function start(a0?: any, a1?: any, a2?: any, a3?: any, a4?: any, a5?: any, ...rest: any[]): any;\nexport declare function writer(a0?: any, ...rest: any[]): string;\nexport declare function isValidSyntax(a0?: any, ...rest: any[]): boolean;\n"
        }
        "cluster" => {
            "export declare const Worker: JsValue;\nexport declare const workers: JsValue;\nexport declare const settings: Json;\nexport declare const isPrimary: boolean;\nexport declare const isMaster: boolean;\nexport declare const isWorker: boolean;\nexport declare const worker: JsValue;\nexport declare const SCHED_NONE: number;\nexport declare const SCHED_RR: number;\nexport declare let schedulingPolicy: number;\nexport declare function on(event: string, listener: (...args: any[]) => void): any;\nexport declare function once(event: string, listener: (...args: any[]) => void): any;\nexport declare function setupPrimary(a0?: any, ...rest: any[]): any;\nexport declare function setupMaster(a0?: any, ...rest: any[]): any;\nexport declare function fork(env?: Json): JsValue;\nexport declare function disconnect(a0?: any, ...rest: any[]): any;\n"
        }
        "http2" => {
            "export interface Http2Settings { headerTableSize: number; enablePush: boolean; initialWindowSize: number; maxFrameSize: number; maxHeaderListSize: number; }\nexport declare const Http2Session: any;\nexport declare const ClientHttp2Session: any;\nexport declare const ServerHttp2Session: any;\nexport declare const Http2Stream: any;\nexport declare const ClientHttp2Stream: any;\nexport declare const ServerHttp2Stream: any;\nexport declare const Http2Server: any;\nexport declare const Http2SecureServer: any;\nexport declare const constants: any;\nexport declare function connect(...__length_3: any[]): any;\nexport declare function createServer(...__length_2: any[]): any;\nexport declare function createSecureServer(...__length_2: any[]): any;\nexport declare function getDefaultSettings(): Http2Settings;\nexport declare function getPackedSettings(settings: Http2Settings): JsValue;\nexport declare function getUnpackedSettings(buffer: JsValue): Http2Settings;\nexport declare function sensitiveHeaders(...argsArray: any[]): any;\n"
        }
        "test" => {
            "export declare function test(...argsArray: any[]): Promise<void>;\nexport declare function describe(...argsArray: any[]): Promise<void>;\nexport declare function suite(...argsArray: any[]): Promise<void>;\nexport declare function it(...argsArray: any[]): Promise<void>;\nexport declare function before(...argsArray: any[]): any;\nexport declare function after(...argsArray: any[]): any;\nexport declare function beforeEach(...argsArray: any[]): any;\nexport declare function afterEach(...argsArray: any[]): any;\nexport declare function run(...argsArray: any[]): any;\nexport declare const mock: any;\nexport declare const assert: any;\nexport default test;\n"
        }
        "test/reporters" => {
            "export interface ReporterResult { done: boolean; value?: string; }\nexport declare class Reporter { next(): Promise<ReporterResult>; }\nexport declare function dot(source: Json): Reporter;\nexport declare function junit(source: Json): Reporter;\nexport declare function lcov(source: Json): Reporter;\nexport declare function spec(source: Json): Reporter;\nexport declare function tap(source: Json): Reporter;\n"
        }
        "sea" => {
            "export declare function isSea(): boolean;\nexport declare function getAsset(key: string, encoding?: string): JsValue;\nexport declare function getRawAsset(key: string): JsValue;\nexport declare function getAssetAsBlob(key: string, options?: Json): JsValue;\nexport declare function getAssetKeys(): Json;\n"
        }
        "sqlite" => {
            "export declare class DatabaseSync { constructor(path: any, options?: any); open(): void; close(): void; exec(sql: string): void; prepare(sql: string): StatementSync; function(name: string, ...rest: JsValue[]): void; aggregate(name: string, options: any): void; location(dbName?: string): string | null; readonly isOpen: boolean; readonly isTransaction: boolean; enableLoadExtension(allow: boolean): void; loadExtension(path: string, entryPoint?: string): void; createSession(options?: any): any; applyChangeset(changeset: JsValue, options?: any): boolean; }\nexport declare class StatementSync { run(...params: JsValue[]): JsValue; get(...params: JsValue[]): JsValue; all(...params: JsValue[]): JsValue; iterate(...params: JsValue[]): JsValue; columns(): JsValue; setReadBigInts(on: boolean): void; setReturnArrays(on: boolean): void; setAllowBareNamedParameters(on: boolean): void; setAllowUnknownNamedParameters(on: boolean): void; readonly sourceSQL: string; readonly expandedSQL: string; }\nexport declare const constants: Json;\nexport declare function backup(source: DatabaseSync, path: any, options?: any): Promise<number>;\n"
        }
        "wasi" => {
            "export declare class WASI { constructor(options: any); wasiImport: JsValue; getImportObject(): JsValue; start(instance: JsValue): number | undefined; initialize(instance: JsValue): void; }\n"
        }
        "_http_agent" | "_http_client" | "_http_common" | "_http_incoming"
        | "_http_outgoing" | "_http_server" | "_tls_common" | "_tls_wrap" => {
            "export declare const Agent: any;\nexport declare const globalAgent: any;\nexport declare const ClientRequest: any;\nexport declare const IncomingMessage: any;\nexport declare const OutgoingMessage: any;\nexport declare const Server: any;\nexport declare const ServerResponse: any;\nexport declare const HTTPParser: any;\nexport declare const SecureContext: any;\nexport declare const TLSSocket: any;\n"
        }
        "_stream_readable" | "_stream_writable" | "_stream_duplex" | "_stream_transform"
        | "_stream_passthrough" | "_stream_wrap" => {
            "export declare const Stream: any;\nexport declare const Readable: any;\nexport declare const Writable: any;\nexport declare const Duplex: any;\nexport declare const Transform: any;\nexport declare const PassThrough: any;\n"
        }
        "child_process" => {
            "export declare class Buffer { toString(encoding?: string): string; }\nexport declare class ChildProcess { on(event: string, listener: (...args: any[]) => void): ChildProcess; send(message: any, callback?: (error: any) => void): boolean; }\nexport declare function spawn(command: string, args?: string[], options?: any): JsValue;\nexport declare function fork(modulePath: string, ...rest: any[]): ChildProcess;\nexport declare function exec(command: string, options: any, callback: (error: Json, stdout: string, stderr: string) => void): JsValue;\nexport declare function exec(command: string, callback: (error: Json, stdout: string, stderr: string) => void): JsValue;\nexport declare function execFile(file: string, args: string[], options: any, callback: (error: Json, stdout: any, stderr: any) => void): JsValue;\nexport declare function execFile(file: string, callback: (error: Json, stdout: string, stderr: string) => void): JsValue;\nexport declare function execFile(file: string, args: string[], callback: (error: Json, stdout: string, stderr: string) => void): JsValue;\nexport declare function execFile(file: string, options: any, callback: (error: Json, stdout: any, stderr: any) => void): JsValue;\nexport declare function spawnSync(command: string, args?: any, options?: any): JsValue;\nexport declare function execFileSync(file: string, args: string[], options: any): any;\nexport declare function execFileSync(file: string, args?: string[]): Buffer;\nexport declare function execSync(command: string, options?: any): any;\nexport declare function _forkChild(a0?: any, a1?: any, ...rest: any[]): any;\n"
        }
        "punycode" => {
            "export declare function encode(input: any): string;\nexport declare function decode(input: any): string;\nexport declare function toASCII(input: any): string;\nexport declare function toUnicode(input: any): string;\n"
        }
        "buffer" => {
            "export declare class Buffer { static from(value: Json, encoding?: string): Buffer; static alloc(size: number, fill?: Json, encoding?: string): Buffer; static byteLength(value: string, encoding?: string): number; static concat(values: Buffer[]): Buffer; toString(encoding?: string): string; subarray(start?: number, end?: number): Buffer; readUInt16LE(offset?: number): number; readInt32BE(offset?: number): number; writeUInt16LE(value: number, offset?: number): number; writeInt32BE(value: number, offset?: number): number; }\nexport declare function SlowBuffer(...__length_1: any[]): any;\nexport declare class Blob { constructor(...args: any[]); [key: string]: any; }\nexport declare class File { constructor(...args: any[]); [key: string]: any; }\nexport declare function atob(...__length_1: any[]): string;\nexport declare function btoa(...__length_1: any[]): string;\nexport declare function byteLength(value: string, encoding?: string): number;\nexport declare function isUtf8(...__length_1: any[]): any;\nexport declare function isAscii(...__length_1: any[]): any;\nexport declare function transcode(...__length_3: any[]): any;\nexport declare const constants: any;\nexport declare const kMaxLength: number;\nexport declare const INSPECT_MAX_BYTES: number;\nexport declare const kStringMaxLength: number;\nexport declare function resolveObjectURL(...__length_1: any[]): any;\n"
        }
        "string_decoder" => {
            "export declare class StringDecoder { constructor(encoding?: string); write(buffer: Json): string; end(buffer?: Json): string; }\n"
        }
        "timers" => {
            "export declare function setTimeout(callback: () => void, delay?: number): JsValue;\nexport declare function clearTimeout(handle: JsValue): void;\nexport declare function setInterval(callback: () => void, delay?: number): JsValue;\nexport declare function clearInterval(handle: JsValue): void;\nexport declare function setImmediate(callback: () => void): JsValue;\nexport declare function clearImmediate(handle: JsValue): void;\n"
        }
        "timers/promises" => {
            "export declare const scheduler: any;\nexport declare function setTimeout(delay: number, value: Json, options: any): Promise<Json>;\nexport declare function setTimeout(delay: number, value?: Json): Promise<Json>;\nexport declare function setImmediate(value: Json, options: any): Promise<Json>;\nexport declare function setImmediate(value?: Json): Promise<Json>;\nexport declare function setInterval(...__length_2: any[]): any;\n"
        }
        "stream" => {
            // A deliberately practical (not exhaustive) ambient surface
            // for the real, already-fully-implemented JS runtime
            // (`registry/builtins/streams/core.rs` -- a faithful
            // `Readable`/`Writable`/`Duplex`/`Transform`/`PassThrough`,
            // including `.read()`/`.write()`/`.pipe()`/async iteration/
            // `.map()`/`.filter()`/etc.): previously declared only a
            // handful of methods per class with NO real `extends`
            // relationship between any of them (each a flat, standalone
            // declaration), so a *third-party package's own* class
            // extending one of these (real example: csv-parse's `Parser
            // extends stream.Transform`) inherited nothing at all beyond
            // that handful -- most critically, no `Readable.prototype.
            // read`, the single most common method a `Transform`-based
            // package's consumer actually calls (`while ((chunk =
            // stream.read()) !== null) { ... }`, Node's own documented
            // idiom). Fixed by adding the missing widely-used methods,
            // matching the runtime's own real surface, and real
            // `extends` clauses mirroring the runtime's actual prototype
            // chain (`Duplex extends Readable`, `Transform extends
            // Duplex`, `PassThrough extends Transform`) so inheritance
            // resolves correctly through `thaw-bridge`'s existing same-
            // file class-extends mechanism. `Writable`'s own members are
            // still repeated directly on `Duplex` (TypeScript has no
            // multiple inheritance for classes) rather than modeled via
            // a second `extends`, matching how the runtime itself copies
            // `Writable.prototype`'s methods onto `Duplex`/`Transform`.
            "export declare class Stream { constructor(options?: any); }\nexport declare class Readable { constructor(options?: any); static from(value: Json, options?: any): Readable; on(event: string, listener: (value: JsValue) => void): Readable; on(event: string, listener: () => void): Readable; on(event: string, listener: (...args: any[]) => void): Readable; once(event: string, listener: (value: JsValue) => void): Readable; once(event: string, listener: () => void): Readable; off(event: string, listener: (...args: any[]) => void): Readable; removeListener(event: string, listener: (...args: any[]) => void): Readable; emit(event: string, ...args: any[]): boolean; pipe(destination: JsValue, options?: any): JsValue; unpipe(destination?: JsValue): Readable; pause(): Readable; resume(): Readable; isPaused(): boolean; read(size?: number): JsValue; setEncoding(encoding: string): Readable; push(chunk: Json, encoding?: string): boolean; unshift(chunk: Json, encoding?: string): boolean; destroy(error?: any): Readable; wrap(source: JsValue): Readable; readable: boolean; readableEnded: boolean; readableFlowing: boolean | null; readableHighWaterMark: number; readableLength: number; destroyed: boolean; closed: boolean; errored: any; }\nexport interface WritableOptions { highWaterMark?: number; objectMode?: boolean; encoding?: string; decodeStrings?: boolean; defaultEncoding?: string; autoDestroy?: boolean; emitClose?: boolean; allowHalfOpen?: boolean; readableObjectMode?: boolean; writableObjectMode?: boolean; readableHighWaterMark?: number; writableHighWaterMark?: number; signal?: any; construct?: any; destroy?: any; final?: any; writev?: any; write?: (chunk: JsValue, encoding: string, callback: () => void) => void; }\nexport interface DuplexOptions { highWaterMark?: number; objectMode?: boolean; encoding?: string; decodeStrings?: boolean; defaultEncoding?: string; autoDestroy?: boolean; emitClose?: boolean; allowHalfOpen?: boolean; readableObjectMode?: boolean; writableObjectMode?: boolean; readableHighWaterMark?: number; writableHighWaterMark?: number; signal?: any; construct?: any; destroy?: any; final?: any; writev?: any; read?: () => void; write?: (chunk: JsValue, encoding: string, callback: () => void) => void; }\nexport interface TransformOptions { highWaterMark?: number; objectMode?: boolean; encoding?: string; decodeStrings?: boolean; defaultEncoding?: string; autoDestroy?: boolean; emitClose?: boolean; allowHalfOpen?: boolean; readableObjectMode?: boolean; writableObjectMode?: boolean; readableHighWaterMark?: number; writableHighWaterMark?: number; signal?: any; construct?: any; destroy?: any; final?: any; writev?: any; read?: () => void; write?: (chunk: JsValue, encoding: string, callback: () => void) => void; transform?: (chunk: JsValue, encoding: string, callback: (error?: any, data?: Json) => void) => void; }\nexport interface TransformFlushOptions { highWaterMark?: number; objectMode?: boolean; encoding?: string; decodeStrings?: boolean; defaultEncoding?: string; autoDestroy?: boolean; emitClose?: boolean; allowHalfOpen?: boolean; readableObjectMode?: boolean; writableObjectMode?: boolean; readableHighWaterMark?: number; writableHighWaterMark?: number; signal?: any; construct?: any; destroy?: any; final?: any; writev?: any; read?: () => void; write?: (chunk: JsValue, encoding: string, callback: () => void) => void; transform?: (chunk: JsValue, encoding: string, callback: (error?: any, data?: Json) => void) => void; flush?: (callback: (error?: any, data?: Json) => void) => void; }\nexport declare class Writable { constructor(options?: WritableOptions); on(event: string, listener: (value: JsValue) => void): Writable; on(event: string, listener: () => void): Writable; on(event: string, listener: (...args: any[]) => void): Writable; once(event: string, listener: (value: JsValue) => void): Writable; once(event: string, listener: () => void): Writable; off(event: string, listener: (...args: any[]) => void): Writable; removeListener(event: string, listener: (...args: any[]) => void): Writable; emit(event: string, ...args: any[]): boolean; write(chunk: Json, callback?: (error?: any) => void): boolean; write(chunk: Json, encoding: string, callback?: (error?: any) => void): boolean; end(callback?: () => void): Writable; end(chunk: Json, callback?: () => void): Writable; end(chunk?: Json, encoding?: string, callback?: () => void): Writable; cork(): void; uncork(): void; destroy(error?: any): Writable; setDefaultEncoding(encoding: string): Writable; writable: boolean; writableEnded: boolean; writableFinished: boolean; writableHighWaterMark: number; writableLength: number; destroyed: boolean; }\nexport declare class Duplex extends Readable { constructor(options?: DuplexOptions); write(chunk: Json, callback?: (error?: any) => void): boolean; write(chunk: Json, encoding: string, callback?: (error?: any) => void): boolean; end(callback?: () => void): Duplex; end(chunk: Json, callback?: () => void): Duplex; end(chunk?: Json, encoding?: string, callback?: () => void): Duplex; cork(): void; uncork(): void; destroy(error?: any): Duplex; setDefaultEncoding(encoding: string): Duplex; writable: boolean; writableEnded: boolean; writableFinished: boolean; writableHighWaterMark: number; writableLength: number; }\nexport declare class Transform extends Duplex { constructor(); constructor(options: TransformOptions); constructor(options: TransformFlushOptions); }\nexport declare class PassThrough extends Transform { constructor(options?: any); }\nexport declare function pipeline(...args: JsValue[]): JsValue;\nexport declare function compose(...argsArray: any[]): any;\nexport declare function finished(stream: JsValue, callback: (error: any) => void): JsValue;\nexport declare function finished(stream: JsValue, options: any, callback: (error: any) => void): JsValue;\nexport declare function addAbortSignal(signal: any, stream: any): any;\nexport declare function destroy(stream: any, error?: any): any;\nexport declare function isDestroyed(stream: any): boolean;\nexport declare function isDisturbed(stream: any): boolean;\nexport declare function isErrored(stream: any): boolean;\nexport declare function isReadable(stream: any): boolean;\nexport declare function isWritable(stream: any): boolean;\nexport declare function getDefaultHighWaterMark(objectMode: any): number;\nexport declare function setDefaultHighWaterMark(objectMode: any, value: any): void;\nexport declare function duplexPair(options?: any): JsValue;\nexport declare function destroy(stream: any, error: any): void;\nexport declare function _isArrayBufferView(chunk: any): boolean;\nexport declare function _isUint8Array(chunk: any): boolean;\nexport declare function _uint8ArrayToBuffer(chunk: any): any;\nexport interface FileHandle { readFile(options?: any): Promise<any>; writeFile(data: Json, options?: any): Promise<void>; stat(options?: any): Promise<JsValue>; truncate(length?: number): Promise<void>; sync(): Promise<void>; datasync(): Promise<void>; chmod(mode: number): Promise<void>; close(): Promise<void>; createReadStream(options?: any): JsValue; createWriteStream(options?: any): JsValue; }\nexport declare namespace promises { function access(path: string, mode?: any): Promise<void>; function open(path: string, flags?: string, mode?: number): Promise<FileHandle>; function readFile(path: string): Promise<Buffer>; function readFile(path: string, encoding: string): Promise<string>; function readdir(path: string): Promise<string[]>; function readdir(path: string, options: { withFileTypes: true; recursive?: boolean }): JsValue; function readdir(path: string, options: any): Promise<any>; function stat(path: string, options?: any): JsValue; function lstat(path: string, options?: any): JsValue; function writeFile(path: string, data: Json, options?: any): Promise<void>; function appendFile(path: string, data: Json, options?: any): Promise<void>; function mkdir(path: string, options?: any): Promise<any>; function unlink(path: string): Promise<void>; function rm(path: string, options?: any): Promise<void>; function rmdir(path: string, options?: any): Promise<void>; function rename(path: string, destination: string): Promise<void>; function copyFile(path: string, destination: string, mode?: any): Promise<void>; function realpath(...argsArray: any[]): any; function mkdtemp(...argsArray: any[]): any; function mkdtempDisposable(...argsArray: any[]): any; function link(...argsArray: any[]): any; function symlink(...argsArray: any[]): any; function readlink(...argsArray: any[]): any; function chmod(...argsArray: any[]): any; }\n"
        }
        "stream/promises" => {
            "export declare function pipeline(...argsArray: any[]): Promise<JsValue>;\nexport declare function finished(stream: JsValue, options?: any): Promise<void>;\n"
        }
        "stream/consumers" => {
            "export declare function arrayBuffer(stream: JsValue): JsValue;\nexport declare function blob(stream: JsValue): JsValue;\nexport declare function buffer(stream: JsValue): JsValue;\nexport declare function json(stream: JsValue): JsValue;\nexport declare function text(stream: JsValue): JsValue;\n"
        }
        "stream/web" => {
            "export declare const ReadableStreamDefaultController: any;\nexport interface UnderlyingSource { start?: (controller: JsValue) => void; pull?: (controller: JsValue) => void; cancel?: (reason: JsValue) => void; type?: string; autoAllocateChunkSize?: number; }\nexport interface QueuingStrategy { highWaterMark?: number; }\nexport interface ReadableStreamGetReaderOptions { mode?: string; }\nexport declare class ReadableStream { constructor(source?: UnderlyingSource, strategy?: QueuingStrategy); getReader(options?: ReadableStreamGetReaderOptions): JsValue; tee(): JsValue; cancel(reason?: JsValue): JsValue; locked: boolean; }\nexport interface UnderlyingSink { write?: (chunk: Json) => void; close?: () => void; }\nexport declare class WritableStream { constructor(sink?: UnderlyingSink); getWriter(): JsValue; }\nexport interface UnderlyingTransformer { transform?: (chunk: Json, controller: JsValue) => void; }\nexport declare class TransformStream { constructor(transformer?: UnderlyingTransformer); readable: JsValue; writable: JsValue; }\nexport declare class TextEncoderStream { constructor(); readable: JsValue; writable: JsValue; }\nexport declare class TextDecoderStream { constructor(); readable: JsValue; writable: JsValue; }\nexport declare class CompressionStream { constructor(format: string); readable: JsValue; writable: JsValue; }\nexport declare class DecompressionStream { constructor(format: string); readable: JsValue; writable: JsValue; }\nexport declare const ReadableByteStreamController: any;\nexport declare const ReadableStreamBYOBReader: any;\nexport declare const ReadableStreamBYOBRequest: any;\nexport declare const WritableStreamDefaultController: any;\nexport declare const TransformStreamDefaultController: any;\n"
        }
        "readline" => {
            "export declare class Interface { constructor(options: any); on(event: string, listener: (line: string) => void): Interface; on(event: string, listener: () => void): Interface; once(event: string, listener: (line: string) => void): Interface; close(): void; pause(): Interface; resume(): Interface; question(query: string, callback: (answer: string) => void): void; }\nexport declare function createInterface(input: any, output?: any, completer?: any, terminal?: any): Interface;\nexport declare function clearLine(a0?: any, a1?: any, a2?: any, ...rest: any[]): boolean;\nexport declare function clearScreenDown(a0?: any, a1?: any, ...rest: any[]): boolean;\nexport declare function cursorTo(a0?: any, a1?: any, a2?: any, a3?: any, ...rest: any[]): boolean;\nexport declare function moveCursor(a0?: any, a1?: any, a2?: any, a3?: any, ...rest: any[]): boolean;\nexport declare function emitKeypressEvents(a0?: any, ...rest: any[]): any;\nexport declare const promises: any;\n"
        }
        "readline/promises" => {
            "export declare class Interface { constructor(options: any); closed: boolean; line: string; close(): void; question(query: string, options?: any): Promise<string>; }\nexport declare const Readline: any;\nexport declare function createInterface(input: any, output?: any, completer?: any, terminal?: any): Interface;\n"
        }
        "diagnostics_channel" => {
            "export declare function channel(name: string): JsValue;\nexport declare function hasSubscribers(name: string): boolean;\nexport declare function subscribe(name: string, listener: JsValue): void;\nexport declare function unsubscribe(name: string, listener: JsValue): boolean;\nexport declare function tracingChannel(name: string): JsValue;\n"
        }
        "dns" => {
            "export declare function lookup(hostname: string, callback: (error: unknown, address: string, family: number) => void): void;\nexport declare function lookup(hostname: string, options: any, callback: (error: unknown, address: string, family: number) => void): void;\nexport declare function resolve(...__length_3: any[]): void;\nexport declare function reverse(...__length_2: any[]): void;\nexport declare function getDefaultResultOrder(...argsArray: any[]): string;\nexport declare function setDefaultResultOrder(...__length_1: any[]): void;\nexport declare const promises: any;\n"
        }
        "dns/promises" => {
            "export interface LookupAddress { address: string; family: number; }\nexport declare function lookup(hostname: string, options?: any): Promise<LookupAddress>;\nexport declare function resolve(...__length_2: any[]): any;\nexport declare function reverse(...__length_2: any[]): any;\nexport declare function lookupService(address: string, port: number): Promise<{ hostname: string; service: string }>;\n"
        }
        "dgram" => {
            "export interface SocketAddressInfo { address: string; family: string; port: number; }\nexport declare class Socket { constructor(type: any, listener?: JsValue); bind(port: number, address: string, callback: () => void): Socket; bind(port: number, callback: () => void): Socket; address(): SocketAddressInfo; close(callback?: () => void): Socket; ref(): Socket; unref(): Socket; hasRef(): boolean; }\nexport declare function createSocket(type: any, listener?: JsValue): Socket;\n"
        }
        "async_hooks" => {
            "export declare class AsyncLocalStorage { constructor(options?: any); disable(): void; getStore(): JsValue; enterWith(store: Json): void; run(store: Json, callback: JsValue, ...args: JsValue[]): JsValue; exit(callback: JsValue, ...args: JsValue[]): JsValue; }\nexport declare class AsyncResource { constructor(type: string, options?: any); static bind(callback: JsValue, type?: string, thisArg?: JsValue): JsValue; asyncId(): number; triggerAsyncId(): number; runInAsyncScope(callback: JsValue, thisArg?: JsValue, ...args: JsValue[]): JsValue; emitDestroy(): AsyncResource; bind(callback: JsValue, thisArg?: JsValue): JsValue; }\nexport declare class AsyncHook { enable(): AsyncHook; disable(): AsyncHook; }\nexport declare function createHook(callbacks: JsValue): AsyncHook;\nexport declare function executionAsyncId(): number;\nexport declare function triggerAsyncId(): number;\nexport declare function executionAsyncResource(): JsValue;\nexport declare const asyncWrapProviders: any;\n"
        }
        "tty" => {
            "export declare function isatty(fd: number): boolean;\nexport declare function ReadStream(...argsArray: any[]): any;\nexport declare function WriteStream(...argsArray: any[]): any;\n"
        }
        "tls" => {
            "export declare const DEFAULT_MIN_VERSION: string;\nexport declare const DEFAULT_MAX_VERSION: string;\nexport declare const rootCertificates: string[];\nexport declare function connect(...argsArray: any[]): any;\nexport declare function TLSSocket(...argsArray: any[]): any;\nexport declare function createSecureContext(...__length_1: any[]): any;\nexport declare function checkServerIdentity(...__length_2: any[]): any;\nexport declare function getCiphers(): string[];\nexport declare function Server(...argsArray: any[]): any;\nexport declare function createServer(...__length_2: any[]): any;\n"
        }
        "module" => {
            "export declare function createRequire(filename: string): JsValue;\nexport declare function isBuiltin(moduleName: any): boolean;\nexport declare const builtinModules: string[];\nexport declare function syncBuiltinESMExports(...argsArray: any[]): void;\nexport declare function findSourceMap(...__length_1: any[]): any;\nexport declare function SourceMap(...argsArray: any[]): any;\nexport declare function register(...__length_1: any[]): any;\nexport declare function registerHooks(...__length_1: any[]): any;\nexport declare const constants: any;\nexport declare const globalPaths: any;\nexport declare function _resolveLookupPaths(request: string, parent?: any): any;\nexport declare function _resolveFilename(request: string, parent?: any, isMain?: boolean, options?: any): string;\nexport declare function _findPath(request: string, paths: any, isMain?: boolean): any;\nexport declare function runMain(...rest: any[]): any;\nexport declare const _pathCache: any;\nexport declare function setSourceMapsSupport(enabled: any, ...rest: any[]): void;\nexport declare function getSourceMapsSupport(): any;\nexport declare function enableCompileCache(options?: any): any;\nexport declare function getCompileCacheDir(): string | undefined;\nexport declare function flushCompileCache(): void;\nexport declare function _debug(): void;\nexport declare function _initPaths(): void;\nexport declare function _preloadModules(requests: any): void;\nexport declare function _nodeModulePaths(from: string): string[];\nexport declare function _load(request: string, parent?: any, isMain?: boolean): any;\n"
        }
        "net" => {
            "export declare function isIP(input: string): number;\nexport declare function isIPv4(input: string): boolean;\nexport declare function isIPv6(input: string): boolean;\nexport declare function BlockList(...argsArray: any[]): any;\nexport declare namespace BlockList { function isBlockList(value: any): boolean; }\nexport declare function SocketAddress(options?: any): any;\nexport declare function Socket(...argsArray: any[]): any;\nexport declare function createConnection(...argsArray: any[]): any;\nexport declare function connect(...argsArray: any[]): any;\nexport declare function Server(...argsArray: any[]): any;\nexport declare function createServer(...__length_2: any[]): any;\n"
        }
        "console" => {
            "export declare class Console { constructor(stdout: JsValue, stderr?: JsValue, ignoreErrors?: boolean); log(...args: any[]): void; info(...args: any[]): void; warn(...args: any[]): void; error(...args: any[]): void; debug(...args: any[]): void; dir(object?: any, options?: any): void; dirxml(...args: any[]): void; trace(...args: any[]): void; assert(expression?: any, ...args: any[]): void; table(data?: any, properties?: any): void; group(...args: any[]): void; groupCollapsed(...args: any[]): void; groupEnd(): void; count(label?: any): void; countReset(label?: any): void; time(label?: any): void; timeEnd(label?: any): void; timeLog(label?: any, ...args: any[]): void; clear(): void; }\nexport declare function log(...argsArray: any[]): void;\nexport declare function info(...argsArray: any[]): void;\nexport declare function warn(...argsArray: any[]): void;\nexport declare function error(...argsArray: any[]): void;\n"
        }
        "constants" => "export declare const F_OK: number;\nexport declare const R_OK: number;\nexport declare const W_OK: number;\nexport declare const X_OK: number;\nexport declare const O_RDONLY: number;\nexport declare const O_WRONLY: number;\nexport declare const O_RDWR: number;\n",
        "crypto" => {
            "export declare class Hash { constructor(algorithm: Json); update(data: string | JsValue, encoding?: string | JsValue): Hash; digest(encoding: string): string; copy(): Hash; }\nexport declare class Hmac { constructor(algorithm: Json, key: Json); update(data: string | JsValue, encoding?: string | JsValue): Hmac; digest(encoding: string): string; }\nexport declare class Cipheriv { constructor(algorithm: Json, key: Json, iv: Json); update(data: Json): Buffer; update(data: Json, inputEncoding: string | undefined): Buffer; update(data: Json, inputEncoding: string | undefined, outputEncoding: string): string; final(): Buffer; final(outputEncoding: string): string; setAAD(buffer: Json, options?: any): Cipheriv; getAuthTag(): Buffer; setAuthTag(tag: Json): Cipheriv; setAutoPadding(autoPadding?: boolean): Cipheriv; }\nexport declare class KeyObject { type: string; asymmetricKeyType?: string; }\nexport declare class Sign { constructor(algorithm: Json); update(data: Json, encoding?: string): Sign; sign(privateKey: Json, outputEncoding?: string): JsValue; }\nexport declare class Verify { constructor(algorithm: Json); update(data: Json, encoding?: string): Verify; verify(publicKey: Json, signature: Json, signatureEncoding?: string): boolean; }\nexport declare function createSecretKey(key: Json): KeyObject;\nexport declare function createPrivateKey(key: Json): KeyObject;\nexport declare function createPublicKey(key: Json): KeyObject;\nexport declare function createHash(algorithm__length_2: Json): Hash;\nexport declare function createHash(algorithm: Json, options: any): Hash;\nexport declare function createHmac(algorithm: Json, key: Json): Hmac;\nexport declare function createSign(algorithm: Json): Sign;\nexport declare function createVerify(algorithm: Json): Verify;\nexport declare function sign(algorithm: Json, data: Json, key: Json): JsValue;\nexport declare function verify(algorithm: Json, data: Json, key: Json, signature: Json): boolean;\nexport declare function publicEncrypt(key: Json, buffer: Json): JsValue;\nexport declare function privateDecrypt(key: Json, buffer: Json): JsValue;\nexport declare function generateKeyPairSync(type: string, options?: any): any;\nexport declare function generateKeyPair(type: string, options: any, callback: (error: any, publicKey: any, privateKey: any) => void): void;\nexport declare const constants: any;\nexport declare function createCipheriv(algorithm: Json, key: Json, iv: Json, options?: any): Cipheriv;\nexport declare function createDecipheriv(algorithm: Json, key: Json, iv: Json, options?: any): Cipheriv;\nexport declare function pbkdf2Sync(password: Json, salt: Json, iterations: number, keylen: number, digest: Json): Buffer;\nexport declare function scrypt(password: Json, salt: Json, keylen: number, options: any, callback__length_4: (error: any, value: Buffer) => void): void;\nexport declare function scrypt(password: Json, salt: Json, keylen: number, callback: (error: any, value: Buffer) => void): void;\nexport declare function scryptSync(password: Json, salt: Json, keylen: number, ...rest: any[]): Buffer;\nexport declare function randomBytes(size__length_2: number | JsValue): Buffer;\nexport declare function randomBytes(size: number | JsValue, callback: (error: any, buf: Buffer) => void): void;\nexport declare function randomFill(...__length_4: any[]): any;\nexport declare function randomFillSync(buffer: Buffer, ...rest: any[]): Buffer;\nexport declare function randomInt(max__length_3: number): number;\nexport declare function randomInt(min: number, max: number): number;\nexport declare function randomUUID(options?: Json): string;\nexport declare function timingSafeEqual(...rest: any[]): boolean;\nexport declare function getHashes(): string[];\nexport declare function getCiphers(): string[];\nexport declare function hkdfSync(digest: string, ikm: Json, salt: Json, info: Json, keylen: number): Buffer;\nexport declare function hkdf(digest: string, ikm: Json, salt: Json, info: Json, keylen: number, callback: (error: any, derivedKey: Buffer) => void): void;\nexport declare function pbkdf2(password: Json, salt: Json, iterations: number, keylen: number, digest: Json, callback: (error: any, derivedKey: Buffer) => void): void\nexport declare function hash(algorithm: Json, data: Json, ...rest: any[]): any;\nexport declare const webcrypto: any;\nexport declare const subtle: any;\nexport declare function getRandomValues(array: Json): Json;\nexport declare function diffieHellman(options: any): Buffer;\nexport declare class ECDH { constructor(curveName: string); generateKeys(encoding?: string, format?: string): any; getPublicKey(encoding?: string, format?: string): any; getPrivateKey(encoding?: string): any; setPrivateKey(privateKey: Json, encoding?: string): void; computeSecret(otherPublicKey: Json, inputEncoding?: string, outputEncoding?: string): any; }\nexport declare function createECDH(curveName: string): ECDH;\n"
        }
        "perf_hooks" => {
            "export declare class Performance { timeOrigin: number; nodeTiming: any; now(): number; mark(name: string, options?: any): PerformanceEntry; measure(name: string, startOrOptions?: any, endMark?: string): PerformanceEntry; getEntries(): PerformanceEntry[]; getEntriesByType(type: string): PerformanceEntry[]; getEntriesByName(name: string, type?: string): PerformanceEntry[]; clearMarks(name?: string): void; clearMeasures(name?: string): void; timerify(fn: (arg: any) => any, options?: any): (arg: any) => any; eventLoopUtilization(previous?: any, other?: any): any; toJSON(): any; }\nexport declare const performance: Performance;\nexport declare class PerformanceEntry { readonly name: string; readonly entryType: string; readonly startTime: number; readonly duration: number; readonly detail: any; }\nexport declare class PerformanceObserverEntryList { getEntries(): PerformanceEntry[]; getEntriesByType(type: string): PerformanceEntry[]; getEntriesByName(name: string, type?: string): PerformanceEntry[]; }\nexport declare class PerformanceObserver { constructor(callback: (list: PerformanceObserverEntryList, observer: PerformanceObserver) => void); observe(options: any): void; disconnect(): void; takeRecords(): PerformanceEntry[]; }\nexport declare class Histogram { readonly min: number; readonly max: number; readonly mean: number; readonly stddev: number; readonly exceeds: number; readonly count: number; readonly percentiles: Map<number, number>; enable(): boolean; disable(): boolean; reset(): void; percentile(value: number): number; percentileBigInt(value: number): bigint; }\nexport declare function monitorEventLoopDelay(...options: any[]): Histogram;\nexport declare function createHistogram(...options: any[]): Histogram;\n"
        }
        "v8" => {
            "export declare function serialize(value: Json): JsValue;\nexport declare function deserialize(value: JsValue): Json;\nexport declare function getHeapStatistics(...argsArray: any[]): any;\nexport declare function getHeapSpaceStatistics(...argsArray: any[]): any;\nexport declare function getHeapCodeStatistics(...argsArray: any[]): any;\nexport declare function cachedDataVersionTag(...argsArray: any[]): number;\nexport declare function setFlagsFromString(...__length_1: any[]): void;\nexport declare function isStringOneByteRepresentation(content: string): boolean;\nexport declare function getCppHeapStatistics(...rest: any[]): any;\nexport declare function setHeapSnapshotNearHeapLimit(limit: number): void;\nexport declare function takeCoverage(): void;\nexport declare function stopCoverage(): void;\nexport declare const startupSnapshot: any;\nexport declare class GCProfiler { constructor(); start(): void; stop(): any; }\n"
        }
        "vm" => {
            "export declare function Script(...argsArray: any[]): any;\nexport declare function createContext(...args: JsValue[]): JsValue;\nexport declare function isContext(object: JsValue): boolean;\nexport declare function runInContext(code: string, contextifiedObject: JsValue, options?: JsValue): JsValue;\nexport declare function runInNewContext(code: string, contextObject?: JsValue, options?: JsValue): JsValue;\nexport declare function runInThisContext(code: string, options?: JsValue): JsValue;\nexport declare function compileFunction(code: string, params: JsValue, ...rest: JsValue[]): JsValue;\nexport declare function compileFunction(code: string): JsValue;\nexport declare function createScript(a0?: any, a1?: any, ...rest: any[]): any;\nexport declare function measureMemory(...argsArray: any[]): any;\n"
        }
        "zlib" => {
            "export declare class Buffer { length: number; toString(encoding?: string): string; }\nexport declare function gzipSync(value__length_2: Json): Buffer;\nexport declare function gzipSync(value: Json, options: any): Buffer;\nexport declare function gunzipSync(value__length_2: Json): Buffer;\nexport declare function gunzipSync(value: Json, options: any): Buffer;\nexport declare function deflateSync(value__length_2: Json): Buffer;\nexport declare function deflateSync(value: Json, options: any): Buffer;\nexport declare function inflateSync(value__length_2: Json): Buffer;\nexport declare function inflateSync(value: Json, options: any): Buffer;\nexport declare function unzipSync(value__length_2: Json): Buffer;\nexport declare function unzipSync(value: Json, options: any): Buffer;\nexport declare function deflateRawSync(value__length_2: Json): Buffer;\nexport declare function deflateRawSync(value: Json, options: any): Buffer;\nexport declare function inflateRawSync(value__length_2: Json): Buffer;\nexport declare function inflateRawSync(value: Json, options: any): Buffer;\nexport declare const constants: any;\nexport declare function zstdCompressSync(value: Json, options?: any): Buffer;\nexport declare function zstdDecompressSync(value: Json, options?: any): Buffer;\nexport declare function zstdCompress(...argsArray__length_3: any[]): void;\nexport declare function zstdDecompress(...argsArray__length_3: any[]): void;\nexport declare function crc32(data: Json, ...rest: any[]): number;\nexport declare function brotliCompressSync(value: Json, options?: any): Buffer;\nexport declare function brotliDecompressSync(value: Json, options?: any): Buffer;\nexport declare function gzip(...__length_3: any[]): void;\nexport declare function gunzip(...__length_3: any[]): void;\nexport declare function deflate(...__length_3: any[]): void;\nexport declare function inflate(...__length_3: any[]): void;\nexport declare function deflateRaw(...__length_3: any[]): void;\nexport declare function inflateRaw(...__length_3: any[]): void;\nexport declare function unzip(...__length_3: any[]): void;\nexport declare function brotliCompress(...__length_3: any[]): void;\nexport declare function brotliDecompress(...__length_3: any[]): void;\nexport declare function createGzip(...__length_1: any[]): any;\nexport declare function createGunzip(...__length_1: any[]): any;\nexport declare function createDeflate(...__length_1: any[]): any;\nexport declare function createInflate(...__length_1: any[]): any;\nexport declare function createDeflateRaw(...__length_1: any[]): any;\nexport declare function createInflateRaw(...__length_1: any[]): any;\nexport declare function createBrotliCompress(...__length_1: any[]): any;\nexport declare function createBrotliDecompress(...__length_1: any[]): any;\nexport declare function BrotliCompress(...__length_1: any[]): any;\nexport declare function BrotliDecompress(...__length_1: any[]): any;\nexport declare const DEFLATE: number;\nexport declare const DEFLATERAW: number;\nexport declare function Deflate(...__length_1: any[]): any;\nexport declare function DeflateRaw(...__length_1: any[]): any;\nexport declare const GUNZIP: number;\nexport declare const GZIP: number;\nexport declare function Gunzip(...__length_1: any[]): any;\nexport declare function Gzip(...__length_1: any[]): any;\nexport declare const INFLATE: number;\nexport declare const INFLATERAW: number;\nexport declare function Inflate(...__length_1: any[]): any;\nexport declare function InflateRaw(...__length_1: any[]): any;\nexport declare const UNZIP: number;\nexport declare function Unzip(...__length_1: any[]): any;\nexport declare const ZLIB_VERNUM: number;\nexport declare const ZSTD_CLEVEL_DEFAULT: number;\nexport declare const ZSTD_COMPRESS: number;\nexport declare const ZSTD_DECOMPRESS: number;\nexport declare const ZSTD_btlazy2: number;\nexport declare const ZSTD_btopt: number;\nexport declare const ZSTD_btultra: number;\nexport declare const ZSTD_btultra2: number;\nexport declare const ZSTD_c_chainLog: number;\nexport declare const ZSTD_c_checksumFlag: number;\nexport declare const ZSTD_c_compressionLevel: number;\nexport declare const ZSTD_c_contentSizeFlag: number;\nexport declare const ZSTD_c_dictIDFlag: number;\nexport declare const ZSTD_c_enableLongDistanceMatching: number;\nexport declare const ZSTD_c_hashLog: number;\nexport declare const ZSTD_c_jobSize: number;\nexport declare const ZSTD_c_ldmBucketSizeLog: number;\nexport declare const ZSTD_c_ldmHashLog: number;\nexport declare const ZSTD_c_ldmHashRateLog: number;\nexport declare const ZSTD_c_ldmMinMatch: number;\nexport declare const ZSTD_c_minMatch: number;\nexport declare const ZSTD_c_nbWorkers: number;\nexport declare const ZSTD_c_overlapLog: number;\nexport declare const ZSTD_c_searchLog: number;\nexport declare const ZSTD_c_strategy: number;\nexport declare const ZSTD_c_targetLength: number;\nexport declare const ZSTD_c_windowLog: number;\nexport declare const ZSTD_d_windowLogMax: number;\nexport declare const ZSTD_dfast: number;\nexport declare const ZSTD_e_continue: number;\nexport declare const ZSTD_e_end: number;\nexport declare const ZSTD_e_flush: number;\nexport declare const ZSTD_error_GENERIC: number;\nexport declare const ZSTD_error_checksum_wrong: number;\nexport declare const ZSTD_error_corruption_detected: number;\nexport declare const ZSTD_error_dictionaryCreation_failed: number;\nexport declare const ZSTD_error_dictionary_corrupted: number;\nexport declare const ZSTD_error_dictionary_wrong: number;\nexport declare const ZSTD_error_dstBuffer_null: number;\nexport declare const ZSTD_error_dstSize_tooSmall: number;\nexport declare const ZSTD_error_frameParameter_unsupported: number;\nexport declare const ZSTD_error_frameParameter_windowTooLarge: number;\nexport declare const ZSTD_error_init_missing: number;\nexport declare const ZSTD_error_literals_headerWrong: number;\nexport declare const ZSTD_error_maxSymbolValue_tooLarge: number;\nexport declare const ZSTD_error_maxSymbolValue_tooSmall: number;\nexport declare const ZSTD_error_memory_allocation: number;\nexport declare const ZSTD_error_noForwardProgress_destFull: number;\nexport declare const ZSTD_error_noForwardProgress_inputEmpty: number;\nexport declare const ZSTD_error_no_error: number;\nexport declare const ZSTD_error_parameter_combination_unsupported: number;\nexport declare const ZSTD_error_parameter_outOfBound: number;\nexport declare const ZSTD_error_parameter_unsupported: number;\nexport declare const ZSTD_error_prefix_unknown: number;\nexport declare const ZSTD_error_srcSize_wrong: number;\nexport declare const ZSTD_error_stabilityCondition_notRespected: number;\nexport declare const ZSTD_error_stage_wrong: number;\nexport declare const ZSTD_error_tableLog_tooLarge: number;\nexport declare const ZSTD_error_version_unsupported: number;\nexport declare const ZSTD_error_workSpace_tooSmall: number;\nexport declare const ZSTD_fast: number;\nexport declare const ZSTD_greedy: number;\nexport declare const ZSTD_lazy: number;\nexport declare const ZSTD_lazy2: number;\nexport declare const Z_BEST_COMPRESSION: number;\nexport declare const Z_BEST_SPEED: number;\nexport declare const Z_BLOCK: number;\nexport declare const Z_BUF_ERROR: number;\nexport declare const Z_DATA_ERROR: number;\nexport declare const Z_DEFAULT_CHUNK: number;\nexport declare const Z_DEFAULT_COMPRESSION: number;\nexport declare const Z_DEFAULT_LEVEL: number;\nexport declare const Z_DEFAULT_MEMLEVEL: number;\nexport declare const Z_DEFAULT_STRATEGY: number;\nexport declare const Z_DEFAULT_WINDOWBITS: number;\nexport declare const Z_ERRNO: number;\nexport declare const Z_FILTERED: number;\nexport declare const Z_FINISH: number;\nexport declare const Z_FIXED: number;\nexport declare const Z_FULL_FLUSH: number;\nexport declare const Z_HUFFMAN_ONLY: number;\nexport declare const Z_MAX_CHUNK: number;\nexport declare const Z_MAX_LEVEL: number;\nexport declare const Z_MAX_MEMLEVEL: number;\nexport declare const Z_MAX_WINDOWBITS: number;\nexport declare const Z_MEM_ERROR: number;\nexport declare const Z_MIN_CHUNK: number;\nexport declare const Z_MIN_LEVEL: number;\nexport declare const Z_MIN_MEMLEVEL: number;\nexport declare const Z_MIN_WINDOWBITS: number;\nexport declare const Z_NEED_DICT: number;\nexport declare const Z_NO_COMPRESSION: number;\nexport declare const Z_NO_FLUSH: number;\nexport declare const Z_OK: number;\nexport declare const Z_PARTIAL_FLUSH: number;\nexport declare const Z_RLE: number;\nexport declare const Z_STREAM_END: number;\nexport declare const Z_STREAM_ERROR: number;\nexport declare const Z_SYNC_FLUSH: number;\nexport declare const Z_VERSION_ERROR: number;\nexport declare class ZstdCompress { constructor(...args: any[]); [key: string]: any; }\nexport declare class ZstdDecompress { constructor(...args: any[]); [key: string]: any; }\nexport declare const codes: any;\nexport declare function createUnzip(...__length_1: any[]): any;\nexport declare function createZstdCompress(...__length_1: any[]): any;\nexport declare function createZstdDecompress(...__length_1: any[]): any;\nexport declare function zstdCompress(...args: any[]): any;\nexport declare function zstdCompressSync(...args: any[]): any;\nexport declare function zstdDecompress(...args: any[]): any;\nexport declare function zstdDecompressSync(...args: any[]): any;\n"
        }
        "worker_threads" => {
            "export declare const SHARE_ENV: any;\nexport declare const isMainThread: boolean;\nexport declare const isInternalThread: boolean;\nexport declare const threadId: number;\nexport declare const threadName: string;\nexport declare const workerData: any;\nexport declare const parentPort: any;\nexport declare class MessageChannel { constructor(); port1: JsValue; port2: JsValue; }\nexport declare const MessagePort: any;\nexport declare class Worker { stdin: any; stdout: any; stderr: any; constructor(filename: string, options?: any); on(event: string, listener: (...args: any[]) => void): Worker; once(event: string, listener: (...args: any[]) => void): Worker; postMessage(value: any, transferList?: any): void; ref(): Worker; unref(): Worker; terminate(): Promise<number>; }\nexport declare function receiveMessageOnPort(a0?: any, ...rest: any[]): any;\nexport declare function setEnvironmentData(a0?: any, a1?: any, ...rest: any[]): void;\nexport declare function getEnvironmentData(a0?: any, ...rest: any[]): any;\nexport declare function postMessageToThread(a0?: any, a1?: any, a2?: any, a3?: any, ...rest: any[]): Promise<void>;\nexport declare function markAsUntransferable(value: any): void;\nexport declare function isMarkedAsUntransferable(value: any): boolean;\nexport declare function markAsUncloneable(value: any): void;\nexport declare function moveMessagePortToContext(...args: any[]): any;\n"
        }
        "os" => {
            "export declare function arch(): string;\nexport declare function platform(): string;\nexport declare function type(): string;\nexport declare function tmpdir(): string;\nexport declare function homedir(): string;\nexport declare function hostname(): string;\nexport declare function cpus(): any;\nexport declare function availableParallelism(): number;\nexport declare function totalmem(): number;\nexport declare function freemem(): number;\nexport declare function uptime(): number;\nexport declare function endianness(): string;\nexport declare function loadavg(): number[];\nexport declare function release(): string;\nexport declare function version(): string;\nexport declare function machine(): string;\nexport declare function networkInterfaces(): any;\nexport declare function userInfo(options?: any): any;\nexport declare function getPriority(pid?: number | JsValue): number;\nexport declare function setPriority(pid: number | JsValue, priority?: number | JsValue): void;\nexport declare const constants: any;\nexport declare const devNull: string;\nexport declare const EOL: string;\n"
        }
        "url" => {
            "export declare class URLSearchParams { constructor(init?: string); append(name: string, value: string): void; set(name: string, value: string): void; get(name: string): string | null; getAll(name: string): string[]; }\nexport declare class URL { constructor(input: string, base?: string); hostname: string; pathname: string; searchParams: URLSearchParams; }\nexport declare function parse(url: string | JsValue, parseQueryString?: boolean, slashesDenoteHost?: boolean): any;\nexport declare function format(urlObject: any, options?: any): string;\nexport declare function pathToFileURL(path: string | JsValue, options?: any): JsValue;\nexport declare function fileURLToPath(url: string | JsValue, ...options: any[]): string;\nexport declare function urlToHttpOptions(url: JsValue): any;\nexport declare class Url { constructor(); protocol: any; slashes: any; auth: any; host: any; port: any; hostname: any; hash: any; search: any; query: any; pathname: any; path: any; href: any; parse(url: any, parseQueryString?: any, slashesDenoteHost?: any): any; format(): string; resolve(relative: any): string; resolveObject(relative: any): any; parseHost(): void; }\nexport declare function resolve(from: any, to: any): string;\nexport declare function domainToASCII(domain: any): string;\nexport declare function domainToUnicode(domain: any): string;\n"
        }
        "querystring" => {
            "export declare function stringify(object: Json, separator?: string, assignment?: string, options?: Json): string;\nexport declare function encode(object: Json, separator?: string, assignment?: string, options?: Json): string;\nexport declare function parse(text: any, separator?: any, assignment?: any, options?: any): any;\nexport declare function decode(text: any, separator?: any, assignment?: any, options?: any): any;\nexport declare function escape(value: Json): string;\nexport declare function unescape(value: Json, a1?: any): string;\nexport declare function unescapeBuffer(value: any, decodeSpaces?: any): Buffer;\n"
        }
        "events" => {
            "export declare class EventEmitter { constructor(options?: any); static init(options?: any): void; on(event: any, listener: (...args: any[]) => void): EventEmitter; on(event: any, listener: (first: any, second?: any) => void): EventEmitter; addListener(event: any, listener: (...args: any[]) => void): EventEmitter; once(event: any, listener: (...args: any[]) => void): EventEmitter; once(event: any, listener: (first: any, second?: any) => void): EventEmitter; off(event: any, listener: (...args: any[]) => void): EventEmitter; removeListener(event: any, listener: (...args: any[]) => void): EventEmitter; emit(event: any, ...args: any[]): boolean; listenerCount(event: any): number; removeAllListeners(event?: any): EventEmitter; }\nexport default EventEmitter;\nexport declare function once(emitter: EventEmitter, event: any, ...options: any[]): Promise<any[]>;\nexport declare function on(emitter: EventEmitter, event: any, ...options: any[]): AsyncIterable<any[]>;\nexport declare const errorMonitor: symbol;\nexport declare const captureRejectionSymbol: symbol;\nexport declare function getEventListeners(emitter: EventEmitter, event: any): any[];\nexport declare function getMaxListeners(emitter: EventEmitter): number;\nexport declare function setMaxListeners(...args: any[]): void;\nexport declare class EventEmitterAsyncResource { constructor(options: any); readonly asyncId: number; readonly triggerAsyncId: number; emitDestroy(): EventEmitterAsyncResource; [key: string]: any; }\nexport declare function addAbortListener(signal: any, listener: any): any;\nexport declare const captureRejections: any;\nexport declare const defaultMaxListeners: any;\nexport declare function init(options?: any): any;\nexport declare function listenerCount(emitter: EventEmitter, event: any): number;\nexport declare const usingDomains: boolean;\n"
        }
        "assert" | "assert/strict" => {
            "export declare function ok(value: Json, message?: string): void;\nexport declare function equal(actual: Json, expected: Json, message?: string): void;\nexport declare function notEqual(actual: Json, expected: Json, message?: string): void;\nexport declare function strictEqual(actual: Json, expected: Json, message?: string): void;\nexport declare function notStrictEqual(actual: Json, expected: Json, message?: string): void;\nexport declare function deepEqual(actual: Json, expected: Json, message?: string): void;\nexport declare function notDeepEqual(actual: Json, expected: Json, message?: string): void;\nexport declare function deepStrictEqual(actual: Json, expected: Json, message?: string): void;\nexport declare function notDeepStrictEqual(actual: Json, expected: Json, message?: string): void;\nexport declare function fail(message?: string): void;\nexport declare function throws(...argsArray: any[]): any;\nexport declare function doesNotThrow(...argsArray: any[]): void;\nexport declare function ifError(value: Json): void;\nexport declare function match(input: Json, regexp: Json, message?: string): void;\nexport declare function doesNotMatch(input: Json, regexp: Json, message?: string): void;\nexport declare function rejects(promiseFn: () => Promise<any>, expected?: any, message?: string): Promise<void>;\nexport declare function doesNotReject(promiseFn: () => Promise<any>, expected?: any, message?: string): Promise<void>;\nexport declare class AssertionError { constructor(options: any); name: string; message: string; code: string; actual: JsValue; expected: JsValue; operator: string; generatedMessage: boolean; }\nexport declare const strict: any;\nexport declare class Assert { constructor(options?: any); [key: string]: any; }\nexport declare class CallTracker { constructor(); [key: string]: any; }\n"
        }
        "fs" => {
            "export declare class Stats { size: number; isFile(): boolean; isDirectory(): boolean; isSymbolicLink(): boolean; }\nexport declare function existsSync(path?: string | JsValue): boolean;\nexport declare function readFileSync(path__length_2: string | JsValue): Buffer;\nexport declare function readFileSync(path: string | JsValue, encoding: string): string;\nexport declare function readFileSync(path: string | JsValue, options: any): any;\nexport declare function readFile(path: string | JsValue, callback__length_3: (err: JsValue, data: JsValue) => void): void;\nexport declare function readFile(path: string | JsValue, encoding: string, callback: (err: JsValue, data: JsValue) => void): void;\nexport declare function readFile(path: string | JsValue, options: any, callback: (err: JsValue, data: JsValue) => void): void;\nexport declare function writeFileSync(path: string | JsValue, data: Json, options?: any): void;\nexport declare function appendFileSync(path: string | JsValue, data: Json, options?: any): void;\nexport declare function mkdirSync(path: string | JsValue, options?: any): boolean;\nexport declare function readdirSync(path__length_2: string | JsValue): string[];\nexport declare function readdirSync(path: string | JsValue, options: { withFileTypes: true; recursive?: boolean }): JsValue;\nexport declare function readdirSync(path: string | JsValue, options: any): any;\nexport declare function statSync(path: string | JsValue): Stats;\nexport declare function statSync(path: string | JsValue, options: any): any;\nexport declare function lstatSync(path: string | JsValue): Stats;\nexport declare function unlinkSync(path: string | JsValue): any;\nexport declare function rmSync(path: string | JsValue, options?: any): any;\nexport declare function rmdirSync(path: string | JsValue, options?: any): any;\nexport declare function renameSync(path: string | JsValue, destination: string | JsValue): any;\nexport declare function copyFileSync(path: string | JsValue, destination: string | JsValue, mode?: any): any;\nexport declare function cpSync(path: string | JsValue, destination: string | JsValue, options?: any): any;\nexport declare function realpathSync(path__length_2: string | JsValue): any;\nexport declare function realpathSync(path: string | JsValue, options: any): any;\nexport declare namespace realpathSync { function native(path: string | JsValue, options?: any): any; }\nexport declare function mkdtempSync(path: string | JsValue, options?: any): any;\nexport declare function mkdtempDisposableSync(path: string | JsValue, options?: any): any;\nexport declare function openAsBlob(path: string | JsValue, options__length_1?: any): Promise<any>;\nexport declare function linkSync(path: string | JsValue, destination: string | JsValue): any;\nexport declare function symlinkSync(path: string | JsValue, destination__length_3: string | JsValue): any;\nexport declare function symlinkSync(path: string | JsValue, destination: string | JsValue, type: string): any;\nexport declare function readlinkSync(path__length_2: string | JsValue): any;\nexport declare function readlinkSync(path: string | JsValue, options: any): any;\nexport declare function chmodSync(path: string | JsValue, mode: any): any;\nexport declare function watch(path: string | JsValue, listener__length_3: (eventType: string, filename: string) => void): JsValue;\nexport declare function watch(path: string | JsValue, options: any, listener: (eventType: string, filename: string) => void): JsValue;\nexport declare const promises: any;\nexport declare const constants: any;\nexport declare const F_OK: number;\nexport declare const R_OK: number;\nexport declare const W_OK: number;\nexport declare const X_OK: number;\nexport declare function accessSync(path: string | JsValue, mode?: any): void;\nexport declare function stat(path: string | JsValue, callback__length_1: (err: JsValue, stats: Stats) => void): void;\nexport declare function stat(path: string | JsValue, options: any, callback: (err: JsValue, stats: any) => void): void;\nexport declare function lstat(path: string | JsValue, callback__length_1: (err: JsValue, stats: Stats) => void): void;\nexport declare function lstat(path: string | JsValue, options: any, callback: (err: JsValue, stats: any) => void): void;\nexport declare function writeFile(path: string | JsValue, data: Json, callback__length_4: (err: JsValue) => void): void;\nexport declare function writeFile(path: string | JsValue, data: Json, options: any, callback: (err: JsValue) => void): void;\nexport declare function readdir(path: string | JsValue, callback__length_3: (err: JsValue, names: string[]) => void): void;\nexport declare function readdir(path: string | JsValue, options: any, callback: (err: JsValue, names: any) => void): void;\nexport declare function exists(path: string | JsValue, callback: (exists: boolean) => void): void;\nexport declare function mkdir(path: string | JsValue, options: any, callback: (err: JsValue, path: JsValue) => void): void;\nexport declare function unlink(path: string | JsValue, callback: (err: JsValue) => void): void;\nexport declare function createReadStream(path: string | JsValue, options?: any): JsValue;\nexport declare function createWriteStream(path: string | JsValue, options?: any): JsValue;\nexport declare class Dir { constructor(...args: any[]); [key: string]: any; }\nexport declare class Dirent { name: string; parentPath: string; path: string; isFile(): boolean; isDirectory(): boolean; isSymbolicLink(): boolean; isBlockDevice(): boolean; isCharacterDevice(): boolean; isFIFO(): boolean; isSocket(): boolean; }\nexport declare class FileReadStream { constructor(...args: any[]); [key: string]: any; }\nexport declare class FileWriteStream { constructor(...args: any[]); [key: string]: any; }\nexport declare class ReadStream { constructor(...args: any[]); [key: string]: any; }\nexport declare class WriteStream { constructor(...args: any[]); [key: string]: any; }\nexport declare function _toUnixTimestamp(...__length_1: any[]): any;\nexport declare function access(...__length_3: any[]): any;\nexport declare function appendFile(...__length_4: any[]): any;\nexport declare function chmod(...__length_3: any[]): any;\nexport declare function chown(...__length_4: any[]): any;\nexport declare function close(...__length_1: any[]): any;\nexport declare function copyFile(...__length_4: any[]): any;\nexport declare function cp(...__length_4: any[]): any;\nexport declare function fchmod(...__length_3: any[]): any;\nexport declare function fchmodSync(...__length_2: any[]): any;\nexport declare function fchown(...__length_4: any[]): any;\nexport declare function fchownSync(...__length_3: any[]): any;\nexport declare function fdatasync(...__length_2: any[]): any;\nexport declare function fstat(...__length_1: any[]): any;\nexport declare function fsync(...__length_2: any[]): any;\nexport declare function ftruncate(...__length_1: any[]): any;\nexport declare function futimes(...__length_4: any[]): any;\nexport declare function futimesSync(...__length_3: any[]): any;\nexport declare const lchmod: any;\nexport declare const lchmodSync: any;\nexport declare function lchown(...__length_4: any[]): any;\nexport declare function link(...__length_3: any[]): any;\nexport declare function lutimes(...__length_4: any[]): any;\nexport declare function mkdtemp(...__length_3: any[]): any;\nexport declare function open(...__length_4: any[]): any;\nexport declare function opendir(...__length_3: any[]): any;\nexport declare function read(...__length_6: any[]): any;\nexport declare function readlink(...__length_3: any[]): any;\nexport declare function readv(...__length_4: any[]): any;\nexport declare function realpath(...__length_3: any[]): any;\nexport declare namespace realpath { function native(path: string | JsValue, callback: any): any; function native(path: string | JsValue, options: any, callback: any): any; }\nexport declare function rename(...__length_3: any[]): any;\nexport declare function rm(...__length_3: any[]): any;\nexport declare function rmdir(...__length_3: any[]): any;\nexport declare function statfs(...__length_1: any[]): any;\nexport declare function symlink(...__length_4: any[]): any;\nexport declare function truncate(...__length_3: any[]): any;\nexport declare function utimes(...__length_4: any[]): any;\nexport declare function write(...__length_6: any[]): any;\nexport declare function writev(...__length_4: any[]): any;\n"
        }
        "fs/promises" => {
            "export interface FileHandle { readFile(options?: any): Promise<any>; writeFile(data: Json, options?: any): Promise<void>; stat(options?: any): Promise<JsValue>; truncate(length?: number): Promise<void>; sync(): Promise<void>; datasync(): Promise<void>; chmod(mode: number): Promise<void>; close(): Promise<void>; createReadStream(options?: any): JsValue; createWriteStream(options?: any): JsValue; }\nexport declare function access(path: string | JsValue, mode__length_1?: any): Promise<void>;\nexport declare function open(path: string | JsValue, flags?: string, mode?: number): Promise<FileHandle>;\nexport declare function readFile(path__length_2: string | JsValue): Promise<Buffer>;\nexport declare function readFile(path: string | JsValue, encoding: string): Promise<string>;\nexport declare function readFile(path: string | JsValue, options: any): Promise<any>;\nexport declare function readdir(path__length_2: string | JsValue): Promise<string[]>;\nexport declare function readdir(path: string | JsValue, options: { withFileTypes: true; recursive?: boolean }): JsValue;\nexport declare function readdir(path: string | JsValue, options: any): Promise<JsValue>;\nexport declare function stat(path: string | JsValue, options__length_1?: any): JsValue;\nexport declare function lstat(path: string | JsValue, options__length_1?: any): JsValue;\nexport declare function writeFile(path: string | JsValue, data: Json, options?: any): Promise<void>;\nexport declare function appendFile(path: string | JsValue, data: Json, options?: any): Promise<void>;\nexport declare function mkdir(path: string | JsValue, options?: any): Promise<any>;\nexport declare function unlink(path: string | JsValue): Promise<void>;\nexport declare function rm(path: string | JsValue, options?: any): Promise<void>;\nexport declare function rmdir(path: string | JsValue, options?: any): Promise<void>;\nexport declare function rename(path: string | JsValue, destination: string | JsValue): Promise<void>\nexport declare function cp(path: string | JsValue, destination: string | JsValue, options?: any): Promise<void>;\nexport declare function copyFile(path: string | JsValue, destination: string | JsValue, mode?: any): Promise<void>;\nexport declare function realpath(...__length_2: any[]): any;\nexport declare function mkdtemp(...__length_2: any[]): any;\nexport declare function mkdtempDisposable(...argsArray: any[]): any;\nexport declare function link(...__length_2: any[]): any;\nexport declare function symlink(...__length_3: any[]): any;\nexport declare function readlink(...__length_2: any[]): any;\nexport declare function chmod(...__length_2: any[]): any;\nexport declare const constants: any;\nexport declare function lchmod(...__length_2: any[]): any;\n"
        }
        // `body` is thaw's own convenience field (real Node exposes the
        // request body only as a stream): it holds the fully-read request
        // body as a string, populated before the handler runs.
        // `statusCode` is kept only for backwards compatibility with
        // existing structural annotations; it's meaningless on a server
        // request and always 0. `on` streams that same fully-read body:
        // `data` fires once with the whole body (if non-empty) and `end`
        // once after, both delivered as soon as the synchronous part of
        // the handler returns -- enough for the common "accumulate chunks,
        // process on end" body-reading pattern, but not true incremental
        // streaming (the body is already fully buffered) and not binary
        // (`data` chunks are strings, like `body`). `bodyHex()` is the
        // binary escape hatch: the raw body bytes as a lowercase hex
        // string (thaw strings are NUL-terminated, so a byte-exact body
        // can't ride `body`/`on("data")` directly), mirroring
        // `response.endEncoded(content, "hex")` outbound. Declared as a
        // *function-typed property*, not a method shorthand (`on(...):
        // T`): the latter, mixed into an otherwise-plain-field interface,
        // breaks thaw-hir/thaw-llvm's static-field-offset classification
        // for a native ambient callback parameter (`request.method` then
        // reads garbage); the property form matches `ServerResponse`'s
        // own `setHeader`/`write` closures and classifies correctly.
        // `bodyBytes()` / `endBytes(...)` / `writeBytes(...)` are the
        // first-class `Buffer` (`HirType::Bytes`) surface -- the byte
        // array in and out with no hex detour. Typed as real
        // `Uint8Array` (thaw-bridge's `classify_ts_type` maps it to
        // `HirType::Bytes` while classifying this ambient builtin --
        // see `thaw_bridge::allow_native_bytes_type`'s doc comment for
        // why that mapping is scoped to only ever apply here, never to
        // a real npm package's own `.d.ts`).
        "http" => {
            "export interface IncomingMessage { method: string; url: string; statusCode: number; __thaw_body: () => string; on: (event: string, callback: (chunk: Uint8Array) => void) => boolean; __thaw_bodyHex: () => string; __thaw_bodyBytes: () => Uint8Array; __thaw_getHeader: (name: string) => string; headers: Json; rawHeaders: Json; headersDistinct: Json; trailers: Json; httpVersion: string; httpVersionMajor: number; httpVersionMinor: number; complete: boolean; aborted: boolean; socket: Socket; resume: () => IncomingMessage; once: (event: string, callback: (chunk: Uint8Array) => void) => boolean; off: (event: string, callback: (chunk: Uint8Array) => void) => boolean; addListener: (event: string, callback: (chunk: Uint8Array) => void) => boolean; removeListener: (event: string, callback: (chunk: Uint8Array) => void) => boolean; listenerCount: (event: string) => number; removeAllListeners: (event: string) => boolean; __thaw_onError: (event: string, callback: (error: { message: string; code: string; syscall: string; address: string; port: number }) => void) => boolean; __thaw_onErrorJson: (event: string, callback: (error: Json) => void) => boolean; pause: () => IncomingMessage; setEncoding: (encoding: string) => IncomingMessage; connection: Socket; destroyed: boolean; setTimeout: (ms: number) => IncomingMessage; __thaw_setTimeoutWithCallback: (ms: number, callback: () => void) => IncomingMessage; }\nexport interface ServerResponse { statusCode: number; setHeader: (name: string, value: Json) => ServerResponse; end: (chunk: string) => ServerResponse; write: (chunk: string) => boolean; __thaw_endEncoded: (content: string, encoding: string) => ServerResponse; __thaw_writeBytes: (chunk: Uint8Array) => boolean; __thaw_endBytes: (chunk: Uint8Array) => ServerResponse; statusMessage: string; headersSent: boolean; writableEnded: boolean; writableFinished: boolean; finished: boolean; getHeader: (name: string) => Json; getHeaders: () => Json; getHeaderNames: () => Json; hasHeader: (name: string) => boolean; removeHeader: (name: string) => boolean; __thaw_writeHead: (status: number, message: string, headers: Json) => ServerResponse; writeHead: (status: number, message: Json, headers: Json) => ServerResponse; flushHeaders: () => boolean; on: (event: string, callback: () => void) => ServerResponse; once: (event: string, callback: () => void) => ServerResponse; off: (event: string, callback: () => void) => ServerResponse; destroy: () => ServerResponse; addListener: (event: string, callback: () => void) => ServerResponse; removeListener: (event: string, callback: () => void) => ServerResponse; prependListener: (event: string, callback: () => void) => ServerResponse; prependOnceListener: (event: string, callback: () => void) => ServerResponse; emit: (event: string) => boolean; listenerCount: (event: string) => number; removeAllListeners: (event: string) => ServerResponse; eventNames: () => Json; setMaxListeners: (count: number) => ServerResponse; getMaxListeners: () => number; socket: Socket; writeEarlyHints: (hints: Json) => boolean; writeContinue: () => boolean; writeProcessing: () => boolean; __thaw_writeWithCallback: (chunk: string, callback: (error: Json) => void) => boolean; __thaw_endWithCallback: (chunk: string, callback: (error: Json) => void) => boolean; strictContentLength: boolean; sendDate: boolean; shouldKeepAlive: boolean; closed: boolean; destroyed: boolean; writable: boolean; writableCorked: number; setTimeout: (ms: number) => ServerResponse; __thaw_setTimeoutWithCallback: (ms: number, callback: () => void) => ServerResponse; __thaw_onError: (event: string, callback: (error: Json) => void) => ServerResponse; __thaw_onErrorJson: (event: string, callback: (error: Json) => void) => ServerResponse; _send: (chunk: string) => boolean; }\nexport interface Socket { setTimeout: (ms: number) => Socket; __thaw_setTimeoutWithCallback: (ms: number, callback: () => void) => Socket; destroy: () => Socket; remoteAddress: string; remoteFamily: string; remotePort: number; encrypted: Json; write: (chunk: string) => boolean; end: (chunk: string) => Socket; __thaw_endNow: () => Socket; on: (event: string, callback: () => void) => Socket; once: (event: string, callback: () => void) => Socket; __thaw_onError: (event: string, callback: (error: Json) => void) => Socket; writable: boolean; destroyed: boolean; writableEnded: boolean; setEncoding: (encoding: string) => Socket; }\nexport interface Server { listen: (port: number) => Server; __thaw_listenWithCallback: (port: number, callback: () => void) => Server; __thaw_listenMany: (port: number, count: number) => string; close: () => Server; __thaw_closeWithCallback: (callback: (error: Json) => void) => Server; on: (event: string, callback: () => void) => Server; __thaw_onError: (event: string, callback: (error: { message: string; code: string; syscall: string; address: string; port: number }) => void) => Server; __thaw_onUpgrade: (event: string, callback: (request: IncomingMessage, fd: number, headHex: string) => void) => Server; __thaw_setShouldUpgrade: (callback: (request: IncomingMessage) => boolean) => Server; __thaw_listenWithHostCallback: (port: number, host: string, callback: () => void) => Server; address: () => { address: string; family: string; port: number } | null; closeAllConnections: () => boolean; closeIdleConnections: () => boolean; getConnections: (callback: (error: string, count: number) => void) => boolean; ref: () => Server; unref: () => Server; setTimeout: (ms: number) => Server; __thaw_setTimeoutWithCallback: (ms: number, callback: (socket: Socket) => void) => Server; __thaw_onTimeout: (event: string, callback: (socket: Socket) => void) => Server; __thaw_setNumberOption: (name: string, value: number) => Server; once: (event: string, callback: () => void) => Server; emit: (event: string) => boolean; removeListener: (event: string, callback: () => void) => Server; listenerCount: (event: string) => number; addListener: (event: string, callback: () => void) => Server; off: (event: string, callback: () => void) => Server; prependListener: (event: string, callback: () => void) => Server; prependOnceListener: (event: string, callback: () => void) => Server; listening: boolean; timeout: number; headersTimeout: number; requestTimeout: number; keepAliveTimeout: number; maxHeadersCount: number; maxRequestsPerSocket: number; keepAliveTimeoutBuffer: number; __thaw_listenPathWithCallback: (path: string, callback: () => void) => Server; __thaw_onConnection: (event: string, callback: (socket: Socket) => void) => Server; __thaw_onClientError: (event: string, callback: (error: Json, socket: Socket) => void) => Server; removeAllListeners: (event: string) => Server; }\nexport declare function __thaw_serveOnce(port: number, body: string): string;\nexport declare function __thaw_serveOnceWith(port: number, callback: (target: string) => string): string;\nexport declare function __thaw_createServerOnce(port: number, callback: (request: IncomingMessage, response: ServerResponse) => void): string;\nexport declare function createServer(callback: (request: IncomingMessage, response: ServerResponse) => void): Server;\nexport declare function __thaw_jsCreateServer(options: any, listener: any): any;\nexport declare function __thaw_serverOnRequest(handle: (name: string, value: number) => Server, callback: (request: IncomingMessage, response: ServerResponse) => void): Server;\nexport declare function __thaw_serverOnExpect(handle: (name: string, value: number) => Server, isContinue: boolean, callback: (request: IncomingMessage, response: ServerResponse) => void): Server;\nexport declare const get: JsValue;\nexport declare const request: JsValue;\nexport declare const STATUS_CODES: JsValue;\nexport declare const METHODS: JsValue;\nexport declare const Agent: JsValue;\nexport declare const ClientRequest: JsValue;\nexport declare const OutgoingMessage: JsValue;\nexport declare const Server: JsValue;\nexport declare const IncomingMessage: JsValue;\nexport declare const ServerResponse: JsValue;\nexport declare const globalAgent: JsValue;\n"
        }
        "https" => {
            "export declare function request(...argsArray: any[]): any;\nexport declare function get(url: any, options?: any, callback?: any): any;\nexport declare function createServer(options?: any, requestListener?: any): any;\nexport declare const ClientRequest: any;\nexport declare const IncomingMessage: any;\nexport declare const ServerResponse: any;\nexport declare const Server: any;\nexport declare const globalAgent: any;\n"
        }
        _ => return Err(format!("unsupported Node built-in module `{specifier}`")),
    };
    builtin_module_source(name)
        .ok_or_else(|| format!("unsupported Node built-in module `{specifier}`"))?;
    Ok(ResolvedPackage {
        name: format!("node:{name}"),
        dts_source: format!(
            "{dts_source}{}{}",
            match name {
                "fs" => "export declare function accessSync(path: string | JsValue, mode?: any): void;\nexport declare function opendirSync(path: string | JsValue, options?: any): any;\nexport declare function utimesSync(path: string | JsValue, atime: any, mtime: any): any;\nexport declare function chownSync(...__length_3: any[]): any;\nexport declare function lchownSync(...__length_3: any[]): any;\nexport declare function watchFile(path: string | JsValue, options: any, listener?: any): any;\nexport declare function unwatchFile(path: string | JsValue, listener?: any): void;\nexport declare function globSync(pattern: string | string[], options?: any): any[];\nexport declare function glob(pattern: string | string[], options: any, callback?: any): void;\nexport declare function openSync(path: string | JsValue, flags?: any, mode?: any): number;\nexport declare function closeSync(...__length_1: any[]): void;\nexport declare function fsyncSync(...__length_1: any[]): void;\nexport declare function fdatasyncSync(...__length_1: any[]): void;\nexport declare function readSync(fd: number, buffer: any, offset?: any, length?: any, position?: any): number;\nexport declare function __thawTakeReadSync(): Buffer;\nexport declare function writeSync(fd: number, data: any, offset?: any, length?: any, position?: any): number;\nexport declare function fstatSync(fd: number): any;\nexport declare function ftruncateSync(...__length_2: any[]): void;\nexport declare function readvSync(fd: any, buffers: any, position?: any): number;\nexport declare function writevSync(...__length_3: any[]): number;\nexport declare function statfsSync(path: string | JsValue, options__length_1?: any): any;\nexport declare function lutimesSync(path: string | JsValue, atime: any, mtime: any): void;\nexport declare function truncateSync(path: string | JsValue, length?: any): void;\n",
                "fs/promises" => "export declare function opendir(...__length_3: any[]): any;\nexport declare function cp(source: string | JsValue, destination: string | JsValue, options?: any): Promise<void>;\nexport declare function utimes(...__length_3: any[]): any;\nexport declare function lutimes(...__length_3: any[]): any;\nexport declare function chown(...__length_3: any[]): any;\nexport declare function lchown(...__length_3: any[]): any;\nexport declare function glob(pattern: string | string[], options?: any): AsyncIterable<any>;\nexport declare function watch(path: string | JsValue, options__length_1?: any): AsyncIterable<any>;\nexport declare function statfs(path: string | JsValue, options__length_1?: any): Promise<any>;\nexport declare function truncate(path: string | JsValue, length__length_1?: number): Promise<void>;\n",
                _ => "",
            },
            generated_builtin_declarations(name),
        ),
        dts_path: None,
        native_lib: None,
        native_addon: None,
        native_dependencies: Vec::new(),
        platform_executable: None,
        bundle_js: Some(bundle_builtin_module(name)?),
        runtime_env: BTreeMap::new(),
        version: None,
        dependency_versions: None,
    })
}

/// Node 22 exports of one builtin that its hand-written typings above leave out, by the kind
/// Node has (tools/parity-aot/module_table.tsv); each whitespace-separated name is declared once.
#[derive(Default)]
struct ExportKinds {
    functions: &'static str,
    classes: &'static str,
    numbers: &'static str,
    strings: &'static str,
    booleans: &'static str,
    values: &'static str,
}

/// The declarations of `ExportKinds` for `module`. Every name must also exist at run time with
/// the same `typeof` (the bundle), so the run-time check is what keeps a name in this list.
fn generated_builtin_declarations(module: &str) -> String {
    let kinds = match module {
        "constants" => ExportKinds {
            numbers: "COPYFILE_EXCL COPYFILE_FICLONE COPYFILE_FICLONE_FORCE DH_CHECK_P_NOT_PRIME DH_CHECK_P_NOT_SAFE_PRIME DH_NOT_SUITABLE_GENERATOR DH_UNABLE_TO_CHECK_GENERATOR E2BIG EACCES EADDRINUSE EADDRNOTAVAIL EAFNOSUPPORT EAGAIN EALREADY EBADF EBADMSG EBUSY ECANCELED ECHILD ECONNABORTED ECONNREFUSED ECONNRESET EDEADLK EDESTADDRREQ EDOM EDQUOT EEXIST EFAULT EFBIG EHOSTUNREACH EIDRM EILSEQ EINPROGRESS EINTR EINVAL EIO EISCONN EISDIR ELOOP EMFILE EMLINK EMSGSIZE EMULTIHOP ENAMETOOLONG ENETDOWN ENETRESET ENETUNREACH ENFILE ENOBUFS ENODATA ENODEV ENOENT ENOEXEC ENOLCK ENOLINK ENOMEM ENOMSG ENOPROTOOPT ENOSPC ENOSR ENOSTR ENOSYS ENOTCONN ENOTDIR ENOTEMPTY ENOTSOCK ENOTSUP ENOTTY ENXIO EOPNOTSUPP EOVERFLOW EPERM EPIPE EPROTO EPROTONOSUPPORT EPROTOTYPE ERANGE EROFS ESPIPE ESRCH ESTALE ETIME ETIMEDOUT ETXTBSY EWOULDBLOCK EXDEV OPENSSL_VERSION_NUMBER O_APPEND O_CREAT O_DIRECT O_DIRECTORY O_DSYNC O_EXCL O_NOATIME O_NOCTTY O_NOFOLLOW O_NONBLOCK O_SYNC O_TRUNC POINT_CONVERSION_COMPRESSED POINT_CONVERSION_HYBRID POINT_CONVERSION_UNCOMPRESSED PRIORITY_ABOVE_NORMAL PRIORITY_BELOW_NORMAL PRIORITY_HIGH PRIORITY_HIGHEST PRIORITY_LOW PRIORITY_NORMAL RSA_NO_PADDING RSA_PKCS1_OAEP_PADDING RSA_PKCS1_PADDING RSA_PKCS1_PSS_PADDING RSA_PSS_SALTLEN_AUTO RSA_PSS_SALTLEN_DIGEST RSA_PSS_SALTLEN_MAX_SIGN RSA_X931_PADDING RTLD_DEEPBIND RTLD_GLOBAL RTLD_LAZY RTLD_LOCAL RTLD_NOW SIGABRT SIGALRM SIGBUS SIGCHLD SIGCONT SIGFPE SIGHUP SIGILL SIGINT SIGIO SIGIOT SIGKILL SIGPIPE SIGPOLL SIGPROF SIGPWR SIGQUIT SIGSEGV SIGSTKFLT SIGSTOP SIGSYS SIGTERM SIGTRAP SIGTSTP SIGTTIN SIGTTOU SIGURG SIGUSR1 SIGUSR2 SIGVTALRM SIGWINCH SIGXCPU SIGXFSZ SSL_OP_ALL SSL_OP_ALLOW_NO_DHE_KEX SSL_OP_ALLOW_UNSAFE_LEGACY_RENEGOTIATION SSL_OP_CIPHER_SERVER_PREFERENCE SSL_OP_CISCO_ANYCONNECT SSL_OP_COOKIE_EXCHANGE SSL_OP_CRYPTOPRO_TLSEXT_BUG SSL_OP_DONT_INSERT_EMPTY_FRAGMENTS SSL_OP_LEGACY_SERVER_CONNECT SSL_OP_NO_COMPRESSION SSL_OP_NO_ENCRYPT_THEN_MAC SSL_OP_NO_QUERY_MTU SSL_OP_NO_RENEGOTIATION SSL_OP_NO_SESSION_RESUMPTION_ON_RENEGOTIATION SSL_OP_NO_SSLv2 SSL_OP_NO_SSLv3 SSL_OP_NO_TICKET SSL_OP_NO_TLSv1 SSL_OP_NO_TLSv1_1 SSL_OP_NO_TLSv1_2 SSL_OP_NO_TLSv1_3 SSL_OP_PRIORITIZE_CHACHA SSL_OP_TLS_ROLLBACK_BUG S_IFBLK S_IFCHR S_IFDIR S_IFIFO S_IFLNK S_IFMT S_IFREG S_IFSOCK S_IRGRP S_IROTH S_IRUSR S_IRWXG S_IRWXO S_IRWXU S_IWGRP S_IWOTH S_IWUSR S_IXGRP S_IXOTH S_IXUSR TLS1_1_VERSION TLS1_2_VERSION TLS1_3_VERSION TLS1_VERSION UV_DIRENT_BLOCK UV_DIRENT_CHAR UV_DIRENT_DIR UV_DIRENT_FIFO UV_DIRENT_FILE UV_DIRENT_LINK UV_DIRENT_SOCKET UV_DIRENT_UNKNOWN UV_FS_COPYFILE_EXCL UV_FS_COPYFILE_FICLONE UV_FS_COPYFILE_FICLONE_FORCE UV_FS_O_FILEMAP UV_FS_SYMLINK_DIR UV_FS_SYMLINK_JUNCTION",
            strings: "defaultCoreCipherList",
            ..Default::default()
        },
        "dns/promises" => ExportKinds { classes: "Resolver", strings: "ADDRGETNETWORKPARAMS BADFAMILY BADFLAGS BADHINTS BADNAME BADQUERY BADRESP BADSTR CANCELLED CONNREFUSED DESTRUCTION EOF FILE FORMERR LOADIPHLPAPI NODATA NOMEM NONAME NOTFOUND NOTIMP NOTINITIALIZED REFUSED SERVFAIL TIMEOUT", ..Default::default() },
        "dns" => ExportKinds {
            classes: "Resolver",
            functions: "getServers lookupService/3 resolve4/2 resolve6/2 resolveAny/2 resolveCaa/2 resolveCname/2 resolveMx/2 resolveNaptr/2 resolveNs/2 resolvePtr/2 resolveSoa/2 resolveSrv/2 resolveTlsa/2 resolveTxt/2 setServers/1",
            numbers: "ADDRCONFIG ALL V4MAPPED",
            strings: "ADDRGETNETWORKPARAMS BADFAMILY BADFLAGS BADHINTS BADNAME BADQUERY BADRESP BADSTR CANCELLED CONNREFUSED DESTRUCTION EOF FILE FORMERR LOADIPHLPAPI NODATA NOMEM NONAME NOTFOUND NOTIMP NOTINITIALIZED REFUSED SERVFAIL TIMEOUT",
            ..Default::default()
        },
        "tls" => ExportKinds {
            functions: "SecureContext/4 convertALPNProtocols/2 createSecurePair getCACertificates setDefaultCACertificates/1",
            numbers: "CLIENT_RENEG_LIMIT CLIENT_RENEG_WINDOW",
            strings: "DEFAULT_CIPHERS DEFAULT_ECDH_CURVE",
            ..Default::default()
        },
        "process" => ExportKinds {
            functions: "_debugEnd _debugProcess _fatalException/2 _getActiveHandles _getActiveRequests _kill _linkedBinding/1 _rawDebug _startProfilerIdleNotifier _stopProfilerIdleNotifier _tickCallback abort assert/2 availableMemory binding/1 constrainedMemory dlopen execve/1 getActiveResourcesInfo getBuiltinModule/1 getegid geteuid getgid getgroups getuid hasUncaughtExceptionCaptureCallback initgroups/2 kill/2 loadEnvFile nextTick/1 openStdin reallyExit ref/1 resourceUsage setSourceMapsEnabled/1 setUncaughtExceptionCaptureCallback/1 setegid/1 seteuid/1 setgid/1 setgroups/1 setuid/1 threadCpuUsage/1 umask/1 unref/1",
            numbers: "_eventsCount debugPort pid ppid",
            strings: "arch argv0 execPath platform title version",
            booleans: "_exiting sourceMapsEnabled",
            values: "_events _maxListeners _preload_modules allowedNodeEnvironmentFlags config domain env execArgv exitCode features finalization moduleLoadList release report stderr stdin stdout versions",
            ..Default::default()
        },
        "punycode" => ExportKinds { strings: "version", values: "ucs2", ..Default::default() },
        "worker_threads" => ExportKinds {
            classes: "BroadcastChannel",
            functions: "moveMessagePortToContext",
            values: "resourceLimits",
            ..Default::default()
        },
        "http" => ExportKinds {
            classes: "Agent ClientRequest",
            functions: "CloseEvent MessageEvent WebSocket _connectionListener/1 setMaxIdleHTTPParsers/1 validateHeaderName validateHeaderValue",
            numbers: "maxHeaderSize",
            values: "METHODS STATUS_CODES globalAgent",
            ..Default::default()
        },
        "https" => ExportKinds { classes: "Agent", ..Default::default() },
        "net" => ExportKinds {
            classes: "Stream",
            functions: "_createServerHandle/5 _normalizeArgs/1 _setSimultaneousAccepts getDefaultAutoSelectFamily getDefaultAutoSelectFamilyAttemptTimeout setDefaultAutoSelectFamily/1 setDefaultAutoSelectFamilyAttemptTimeout/1",
            ..Default::default()
        },
        "os" => ExportKinds { functions: "type", ..Default::default() },
        "path" | "path/posix" | "path/win32" => ExportKinds { functions: "_makeLong/1 matchesGlob/2", ..Default::default() },
        "util" | "sys" => ExportKinds {
            functions: "_errnoException _exceptionWithHostPort _extend/2 aborted debug/2 diff/2 getCallSite getCallSites getSystemErrorMessage/1 isBoolean/1 isBuffer/1 isDate isError/1 isFunction/1 isNull/1 isNullOrUndefined/1 isNumber/1 isObject/1 isPrimitive/1 isRegExp isString/1 isSymbol/1 isUndefined/1 log parseEnv/1 setTraceSigInt/1 transferableAbortController transferableAbortSignal",
            ..Default::default()
        },
                "crypto" => ExportKinds {
            classes: "Certificate Decipheriv DiffieHellman DiffieHellmanGroup X509Certificate",
            functions: "checkPrime/1 checkPrimeSync/1 createDiffieHellman/4 createDiffieHellmanGroup/1 generateKey/3 generateKeySync/2 generatePrime/3 generatePrimeSync/1 getCipherInfo/2 getCurves getDiffieHellman/1 getFips privateEncrypt/2 prng pseudoRandomBytes publicDecrypt/2 rng secureHeapUsed setEngine/2 setFips/1",
            numbers: "fips",
            values: "Cipher Decipher",
            ..Default::default()
        },
        "stream" => ExportKinds { numbers: "length", strings: "name", values: "prototype", ..Default::default() },
        "dgram" => ExportKinds { functions: "_createSocketHandle/5", ..Default::default() },
        "timers" => ExportKinds { functions: "_unrefActive/1 active/1 enroll/2 unenroll/1", values: "promises", ..Default::default() },
        "url" => ExportKinds { classes: "Url", functions: "fileURLToPathBuffer/1 resolveObject/2", ..Default::default() },
        "vm" => ExportKinds { values: "constants", ..Default::default() },
        _ => return String::new(),
    };
    let mut out = String::new();
    for name in kinds.classes.split_whitespace() {
        out.push_str(&format!("export declare class {name} {{ constructor(...args: any[]); [key: string]: any; }}\n"));
    }
    for name in kinds.functions.split_whitespace() {
        // `name/N` reports `Function.length` N (see `source_parameter_count`).
        let (name, rest) = match name.split_once('/') {
            Some((name, arity)) => (name, format!("__length_{arity}")),
            None => (name, "args".to_string()),
        };
        out.push_str(&format!("export declare function {name}(...{rest}: any[]): any;\n"));
    }
    for (ty, names) in [
        ("number", kinds.numbers),
        ("string", kinds.strings),
        ("boolean", kinds.booleans),
        ("any", kinds.values),
    ] {
        for name in names.split_whitespace() {
            out.push_str(&format!("export declare const {name}: {ty};\n"));
        }
    }
    out
}

#[cfg(test)]
mod gzip_size_cap_tests {
    use super::*;

    fn gzip(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    #[test]
    fn gzip_size_capped_rejects_output_past_the_limit() {
        let small = gzip(b"module.exports = 1;");
        let mut out = Vec::new();
        gzip_size_capped(small.as_slice()).read_to_end(&mut out).unwrap();
        assert_eq!(out, b"module.exports = 1;");

        let bomb = gzip(&vec![0u8; MAX_DECOMPRESSED_BYTES as usize + 1]);
        let error = gzip_size_capped(bomb.as_slice()).read_to_end(&mut Vec::new()).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    }
}
