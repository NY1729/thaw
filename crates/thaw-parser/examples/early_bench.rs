//! Cost of the early-error pass relative to parsing: parses each file `n` times and times `early::first_error`
//! separately. Usage: `cargo run --release -p thaw-parser --example early_bench -- N file.js...`.

use std::time::{Duration, Instant};
use swc_common::{sync::Lrc, FileName, SourceMap};
use swc_ecma_parser::{lexer::Lexer, EsSyntax, Parser, StringInput, Syntax};
use thaw_parser::early;

fn main() {
    let mut args = std::env::args().skip(1);
    let n: usize = args.next().expect("N").parse().expect("N");
    for path in args {
        let src = std::fs::read_to_string(&path).expect("read");
        let (mut parse, mut early_t) = (Duration::ZERO, Duration::ZERO);
        for _ in 0..n {
            let cm: Lrc<SourceMap> = Default::default();
            let fm = cm.new_source_file(Lrc::new(FileName::Custom("x.js".into())), src.clone());
            let t = Instant::now();
            let mut p = Parser::new_from(Lexer::new(
                Syntax::Es(EsSyntax {
                    explicit_resource_management: true,
                    ..Default::default()
                }),
                Default::default(),
                StringInput::from(&*fm),
                None,
            ));
            let Ok(script) = p.parse_script() else { break };
            parse += t.elapsed();
            let module = swc_ecma_ast::Module {
                span: script.span,
                body: script
                    .body
                    .into_iter()
                    .map(swc_ecma_ast::ModuleItem::Stmt)
                    .collect(),
                shebang: script.shebang,
            };
            let t = Instant::now();
            let r = early::first_error(&module, true, &src, fm.start_pos.0);
            early_t += t.elapsed();
            assert!(r.is_none(), "{path}: unexpected early error");
        }
        println!(
            "{path}: {} bytes, parse {:?}, early {:?} ({:.1}% of parse)",
            src.len(),
            parse / n as u32,
            early_t / n as u32,
            100.0 * early_t.as_secs_f64() / parse.as_secs_f64()
        );
    }
}
