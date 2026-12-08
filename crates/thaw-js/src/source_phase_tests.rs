//! The host-defined `<module source>` specifier: a source-phase import of it gives an %AbstractModuleSource% instance,
//! also through a re-export; other source-phase imports and the evaluation phase of it stay errors.
use super::*;

#[test]
fn module_source_specifier_gives_an_abstract_module_source_instance() {
    let dir = std::env::temp_dir().join(format!("thaw-source-phase-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("re.js"),
        "import source x from '<module source>'; export { x };",
    )
    .unwrap();
    std::fs::write(dir.join("plain.js"), "export const n = 1;").unwrap();
    std::fs::write(
        dir.join("bad.js"),
        "import source p from './plain.js'; export { p };",
    )
    .unwrap();
    let d = dir.to_string_lossy().replace('\\', "/");
    let mut it = Interp::new();
    it.install_module_loader();
    it.run(&format!(
        "var AMS = __thaw_abstract_module_source(); \
         import('{d}/re.js').then(ns => console.log(typeof ns.x, ns.x instanceof AMS)); \
         import.source('<module source>').then(s => console.log('dyn', s instanceof AMS)); \
         import('{d}/bad.js').catch(e => console.log(e.name)); \
         import('<module source>').catch(e => console.log(e.code));"
    ))
    .unwrap_or_else(|e| match e {
        Ctl::Throw(v) => panic!("threw {}", it.to_str(&v)),
        _ => panic!("stray"),
    });
    if let Err(Ctl::Throw(v)) = it.run_jobs() {
        panic!("job threw {} / out {:?}", it.to_str(&v), it.out);
    }
    std::fs::remove_dir_all(&dir).ok();
    let mut out = it.out.clone();
    out.sort();
    assert_eq!(
        out.join("|"),
        "ERR_MODULE_NOT_FOUND|SyntaxError|dyn true|object true"
    );
}
