#[test]
fn class_alias_extras_pointing_at_their_own_wrapper_are_collected() {
    for (label, body) in [
        ("A tag only", "a.tag = i;"),
        ("B self", "a.self = a; a.tag = i;"),
        ("C self then cleared", "a.self = a; a.self = null;"),
    ] {
        let source = format!(
            r#"
class Dog {{ name: string = 'd'; legs: number = 4; }}
function viaSelf(t: Dog, i: number): number {{
  const a: any = t;
  {body}
  return 1;
}}
function churn(n: number): number {{
  let total = 0;
  for (let i = 0; i < n; i++) {{ const t = new Dog(); total += viaSelf(t, i); }}
  return total;
}}
function main(): void {{
  churn(600);
  console.log("done");
}}
"#
        );
        let out = compile_and_run_output_with_env(
            &source,
            "class_alias_extras_cycle_collected",
            &[("THAW_JS_EPH_DEBUG", "1")],
        );
        let hooks: Vec<&str> = out.1.lines().filter(|l| l.contains("reset hook")).collect();
        eprintln!("== {label}: {} resets; last: {:?}", hooks.len(), hooks.last());
        for l in hooks.iter().step_by(10) {
            eprintln!("   {l}");
        }
    }
    panic!("probe");
}
