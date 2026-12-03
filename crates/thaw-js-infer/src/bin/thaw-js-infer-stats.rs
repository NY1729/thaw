//! `thaw-js-infer-stats [--hint] [--optimistic] [--detail] <file.js>...` : per-file inference census.

#[cfg(windows)]
#[path = "../../../thaw-js/src/win_link_stubs.rs"]
mod win_link_stubs;

use thaw_js_infer::{analyze_source, Class, Config, Reason};

fn main() {
    let mut cfg = Config::default();
    let mut dts_root: Option<String> = None;
    let mut smoke_root: Option<String> = None;
    let mut clones = false;
    let (mut detail, mut annotate, mut files) = (false, false, Vec::new());
    for a in std::env::args().skip(1) {
        match a.as_str() {
            "--hint" => cfg.hint_params = true,
            "--optimistic" => cfg.optimistic_uninit = true,
            "--detail" => detail = true,
            "--annotate" => annotate = true,
            "--returns" => cfg.returns = true,
            "--guards" => cfg.guards = true,
            "--clones" => clones = true,
            "--jsdoc" => cfg.jsdoc = true,
            "--defaults" => cfg.default_contract = true,
            a if a.starts_with("--dts=") => {
                let t = std::fs::read_to_string(&a["--dts=".len()..]).unwrap();
                cfg.dts = Some(std::sync::Arc::new(
                    thaw_js_infer::dts::DtsIndex::parse(&t).unwrap(),
                ));
            }
            a if a.starts_with("--smoke-root=") => {
                smoke_root = Some(a["--smoke-root=".len()..].to_string())
            }
            a if a.starts_with("--dts-root=") => {
                dts_root = Some(a["--dts-root=".len()..].to_string())
            }
            _ => files.push(a),
        }
    }
    if annotate {
        // `--annotate <file.js>`: print the TypeScript-annotated source to stdout
        let src = std::fs::read_to_string(&files[0]).unwrap();
        print!("{}", thaw_js_infer::annotate(&src, cfg.clone()).unwrap());
        return;
    }
    println!("pkg\tfns\tconcrete\tnullable\tunion\tany\tdead\tclosed\tany_exprs/exprs\tpasses\tdts_matched\tdts_typed\tthis_matched\tthis_typed\tev_matched\tev_typed\tsound_typed");
    let mut tot = thaw_js_infer::Summary::default();
    for path in files {
        let name = std::path::Path::new(&path)
            .file_stem()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let src = std::fs::read_to_string(&path).unwrap();
        let mut cfg = cfg.clone();
        if let Some(root) = &dts_root {
            let dir = format!("{root}/{name}/thaw_modules");
            if let Ok(rd) = std::fs::read_dir(&dir) {
                for e in rd.flatten() {
                    let p = e.path().join("package.d.ts");
                    if let Ok(t) = std::fs::read_to_string(&p) {
                        match thaw_js_infer::dts::DtsIndex::parse(&t) {
                            Ok(i) => cfg.dts = Some(std::sync::Arc::new(i)),
                            Err(e) => eprintln!("{name}: d.ts parse error: {e}"),
                        }
                    }
                }
            }
        }
        if let Some(root) = &smoke_root {
            // smoke program + README examples of the package, as call-site evidence
            let dir = format!("{root}/proj/{name}/thaw_modules");
            let pkg = std::fs::read_dir(&dir)
                .ok()
                .and_then(|rd| rd.flatten().next())
                .map(|e| e.file_name().to_string_lossy().into_owned());
            if let Some(pkg) = pkg {
                let mut ev = thaw_js_infer::evidence::Evidence::default();
                if let Ok(t) = std::fs::read_to_string(format!("{root}/pk/{name}.ts")) {
                    ev.add_program(&pkg, &t);
                }
                for readme in ["README.md", "readme.md", "Readme.md"] {
                    if let Ok(t) = std::fs::read_to_string(format!(
                        "{root}/proj/{name}/node_modules/{pkg}/{readme}"
                    )) {
                        ev.add_readme(&pkg, &t);
                    }
                }
                cfg.evidence = Some(std::sync::Arc::new(ev));
            }
        }
        if clones {
            let src2 = src.clone();
            let cfg2 = cfg.clone();
            let r = std::thread::Builder::new()
                .stack_size(512 << 20)
                .spawn(move || thaw_js_infer::clone::extract_clones(&src2, cfg2, "__aot_"))
                .unwrap()
                .join()
                .unwrap();
            match r {
                Ok(cs) => {
                    println!("{name}\tCLONES\t{}", cs.len());
                    for c in cs {
                        println!(
                            "--- {:?} ({:?}) -> {:?}\n{}",
                            c.exports, c.params, c.ret, c.ts
                        );
                    }
                }
                Err(e) => println!("{name}\tCLONES-ERROR\t{e}"),
            }
            continue;
        }
        // deep ASTs: run on a big stack
        let r = std::thread::Builder::new()
            .stack_size(512 << 20)
            .spawn(move || analyze_source(&src, cfg))
            .unwrap()
            .join()
            .unwrap();
        let (fns, s) = match r {
            Ok(x) => x,
            Err(e) => {
                println!("{name}\tERROR\t{e}");
                continue;
            }
        };
        let c = |k: Class| s.by_class.get(&k).copied().unwrap_or(0);
        println!(
            "{name}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}/{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            s.functions,
            c(Class::Concrete),
            c(Class::Nullable),
            c(Class::Union),
            c(Class::Any),
            c(Class::Dead),
            s.closed,
            s.any_exprs,
            s.exprs,
            s.passes,
            s.dts_matched,
            s.dts_typed,
            s.this_matched,
            s.this_typed,
            s.ev_matched,
            s.ev_typed,
            s.sound_typed
        );
        let hist = |m: &std::collections::BTreeMap<Reason, usize>| {
            let mut v: Vec<_> = m.iter().collect();
            v.sort_by(|a, b| b.1.cmp(a.1));
            v.iter()
                .take(8)
                .map(|(r, n)| format!("{r:?}={n}"))
                .collect::<Vec<_>>()
                .join(" ")
        };
        println!("  fn-any-reasons: {}", hist(&s.fn_reason));
        println!("  slot-any-reasons: {}", hist(&s.slot_reason));
        if detail {
            for f in fns
                .iter()
                .filter(|f| f.dts && !f.this_typed && !matches!(f.class, Class::Any | Class::Dead))
            {
                println!(
                    "  DTSTYPED {:?} {}@{} class={:?} any_exprs={}/{} ({}) -> {}",
                    f.exports,
                    f.name,
                    f.lo,
                    f.class,
                    f.any_exprs,
                    f.exprs,
                    f.slots
                        .iter()
                        .map(|s| format!("{}:{}", s.0, s.1))
                        .collect::<Vec<_>>()
                        .join(", "),
                    f.ret
                );
            }
            for f in fns.iter().filter(|f| f.closed && !f.exports.is_empty()) {
                println!(
                    "  EXPCLOSED {:?} {}@{} ({}) -> {} trust={}",
                    f.exports,
                    f.name,
                    f.lo,
                    f.slots
                        .iter()
                        .map(|s| format!("{}:{}", s.0, s.1))
                        .collect::<Vec<_>>()
                        .join(", "),
                    f.ret,
                    f.trust
                );
            }
            for f in fns.iter().filter(|f| f.closed && f.dts) {
                println!(
                    "  DTSCLOSED {}@{} ({}) -> {} guard={:?}",
                    f.name,
                    f.lo,
                    f.slots
                        .iter()
                        .map(|s| format!("{}:{}", s.0, s.1))
                        .collect::<Vec<_>>()
                        .join(", "),
                    f.ret,
                    f.guard
                );
            }
            for f in fns
                .iter()
                .filter(|f| f.trust & thaw_js_infer::TRUST_EVIDENCE != 0)
                .take(25)
            {
                println!(
                    "  EVID {}@{} {:?} ({}) -> {} {:?}",
                    f.name,
                    f.lo,
                    f.class,
                    f.slots
                        .iter()
                        .map(|s| format!("{}:{}", s.0, s.1))
                        .collect::<Vec<_>>()
                        .join(", "),
                    f.ret,
                    f.reasons
                );
            }
            for f in fns.iter().filter(|f| f.closed).take(40) {
                println!(
                    "  CLOSED {}@{} ({}) -> {}",
                    f.name,
                    f.lo,
                    f.slots
                        .iter()
                        .map(|s| format!("{}:{}", s.0, s.1))
                        .collect::<Vec<_>>()
                        .join(", "),
                    f.ret
                );
            }
        }
        macro_rules! add { ($($f:ident),*) => {$( tot.$f += s.$f; )*} }
        add!(
            functions,
            closed,
            slots,
            exprs,
            any_exprs,
            dts_matched,
            dts_typed,
            this_matched,
            this_typed,
            ev_matched,
            ev_typed,
            sound_typed,
            guarded
        );
        for (k, v) in &s.by_class {
            *tot.by_class.entry(*k).or_default() += v;
        }
        for (k, v) in &s.dts_reason {
            *tot.dts_reason.entry(*k).or_default() += v;
        }
        for (k, v) in &s.fn_reason {
            *tot.fn_reason.entry(*k).or_default() += v;
        }
        for (k, v) in &s.slot_reason {
            *tot.slot_reason.entry(*k).or_default() += v;
        }
        for (k, v) in &s.slots_by_class {
            *tot.slots_by_class.entry(*k).or_default() += v;
        }
    }
    let c = |k: Class| tot.by_class.get(&k).copied().unwrap_or(0);
    println!(
        "TOTAL\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}/{}\t-\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
        tot.functions,
        c(Class::Concrete),
        c(Class::Nullable),
        c(Class::Union),
        c(Class::Any),
        c(Class::Dead),
        tot.closed,
        tot.any_exprs,
        tot.exprs,
        tot.dts_matched,
        tot.dts_typed,
        tot.this_matched,
        tot.this_typed,
        tot.ev_matched,
        tot.ev_typed,
        tot.sound_typed
    );
    let mut v: Vec<_> = tot.fn_reason.iter().collect();
    v.sort_by(|a, b| b.1.cmp(a.1));
    println!(
        "TOTAL fn-any-reasons: {}",
        v.iter()
            .map(|(r, n)| format!("{r:?}={n}"))
            .collect::<Vec<_>>()
            .join(" ")
    );
    let mut v: Vec<_> = tot.slot_reason.iter().collect();
    v.sort_by(|a, b| b.1.cmp(a.1));
    println!(
        "TOTAL slot-any-reasons: {}",
        v.iter()
            .map(|(r, n)| format!("{r:?}={n}"))
            .collect::<Vec<_>>()
            .join(" ")
    );
    println!("TOTAL guarded: {}", tot.guarded);
    let mut v: Vec<_> = tot.dts_reason.iter().collect();
    v.sort_by(|a, b| b.1.cmp(a.1));
    println!(
        "TOTAL dts-matched-but-any reasons: {}",
        v.iter()
            .map(|(r, n)| format!("{r:?}={n}"))
            .collect::<Vec<_>>()
            .join(" ")
    );
    println!("TOTAL slots by class: {:?}", tot.slots_by_class);
}
