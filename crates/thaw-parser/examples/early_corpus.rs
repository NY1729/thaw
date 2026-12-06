//! Runs the early-error pass over a list of JS files (one path per line on stdin or in the file named by argv[1]) and
//! prints every file where the plain swc parse succeeds but `early::first_error` reports an error, so each can be
//! checked against `node --check`. Usage: `cargo run -p thaw-parser --example early_corpus -- files.txt`.

use swc_common::{sync::Lrc, FileName, SourceMap};
use swc_ecma_parser::{lexer::Lexer, EsSyntax, Parser, StringInput, Syntax};
use thaw_parser::early;

fn main() {
    let list =
        std::fs::read_to_string(std::env::args().nth(1).expect("file list")).expect("read list");
    let (mut total, mut parsed, mut flagged) = (0usize, 0usize, 0usize);
    for path in list.lines().filter(|l| !l.is_empty()) {
        let Ok(src) = std::fs::read_to_string(path) else {
            continue;
        };
        total += 1;
        let src = if let Some(rest) = src.strip_prefix("#!") {
            format!("//{rest}")
        } else {
            src
        };
        let is_mjs = path.ends_with(".mjs");
        let cm: Lrc<SourceMap> = Default::default();
        let fm = cm.new_source_file(Lrc::new(FileName::Custom(path.into())), src.clone());
        let syntax = Syntax::Es(EsSyntax {
            explicit_resource_management: true,
            ..Default::default()
        });
        // script first (CommonJS / sloppy), module when that fails (ES modules)
        let try_script = || {
            let mut p = Parser::new_from(Lexer::new(
                syntax,
                Default::default(),
                StringInput::from(&*fm),
                None,
            ));
            let r = p.parse_script().ok();
            if p.take_errors().is_empty() {
                r
            } else {
                None
            }
        };
        let module = if is_mjs { None } else { try_script() }
            .map(|s| {
                (
                    swc_ecma_ast::Module {
                        span: s.span,
                        body: s
                            .body
                            .into_iter()
                            .map(swc_ecma_ast::ModuleItem::Stmt)
                            .collect(),
                        shebang: s.shebang,
                    },
                    true,
                )
            })
            .or_else(|| {
                let mut p = Parser::new_from(Lexer::new(
                    syntax,
                    Default::default(),
                    StringInput::from(&*fm),
                    None,
                ));
                let r = p.parse_module().ok();
                if p.take_errors().is_empty() {
                    r.map(|m| (m, false))
                } else {
                    None
                }
            });
        let Some((module, script)) = module else {
            continue;
        };
        parsed += 1;
        if let Some((span, msg)) = early::first_error(&module, script, &src, fm.start_pos.0) {
            flagged += 1;
            let loc = cm.lookup_char_pos(span.lo);
            println!("{path}:{}:{} {msg}", loc.line, loc.col.0 + 1);
        }
    }
    eprintln!("files {total}, parsed {parsed}, flagged {flagged}");
}
