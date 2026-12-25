/// The receiver checks `elide_proven_class_asserts` leaves in place.
fn class_checks_after_provenance_pass(source: &str) -> (usize, usize) {
    let mut program = lower(source);
    let before = format!("{program:?}").matches("__thaw_assert_class_identity").count();
    crate::elide_proven_class_asserts(&mut program);
    (before, format!("{program:?}").matches("__thaw_assert_class_identity").count())
}

const VEC_CLASS: &str = "class Vec { x: number; y: number; constructor(x: number, y: number) { this.x = x; this.y = y; } \
    add(o: Vec): Vec { return new Vec(this.x + o.x, this.y + o.y); } len2(): number { return this.x * this.x + this.y * this.y; } }\n";

#[test]
fn provenance_drops_receiver_checks_of_constructed_and_method_returned_instances() {
    let (before, after) = class_checks_after_provenance_pass(&format!(
        "{VEC_CLASS}function main(): void {{ let acc: Vec = new Vec(0, 0); \
         for (let i = 0; i < 3; i++) acc = acc.add(new Vec(i, i)); console.log(acc.len2()); }}"
    ));
    assert_eq!((before, after), (2, 0));
}

#[test]
fn provenance_keeps_checks_of_parameters_captures_and_unproven_assignments() {
    for body in [
        "function f(v: Vec): number { return v.len2(); } function main(): void { console.log(f(new Vec(1, 2))); }",
        "function g(p: Vec): number { let a: Vec = new Vec(1, 2); a = p; return a.len2(); } function main(): void { console.log(g(new Vec(3, 4))); }",
        "function main(): void { let a: Vec = new Vec(1, 2); const g = (): number => a.len2(); console.log(g()); }",
        "function make(): Vec { return new Vec(1, 2); } function run(make: () => Vec): number { const v: Vec = make(); return v.len2(); } function main(): void { console.log(run(() => new Vec(3, 4))); }",
    ] {
        let (before, after) = class_checks_after_provenance_pass(&format!("{VEC_CLASS}{body}"));
        assert!(before > 0 && after == before, "{body}: {before} -> {after}");
    }
}

#[test]
fn provenance_follows_subclass_ancestry_and_factory_returns() {
    let (before, after) = class_checks_after_provenance_pass(&format!(
        "{VEC_CLASS}class Vec3 extends Vec {{ z: number; constructor(x: number, y: number, z: number) {{ super(x, y); this.z = z; }} }}\n\
         function make(n: number): Vec {{ if (n > 1) {{ return new Vec(n, n); }} return new Vec(0, n); }}\n\
         function main(): void {{ const a: Vec3 = new Vec3(1, 2, 3); const b: Vec = make(2); console.log(a.len2(), b.len2()); }}"
    ));
    assert_eq!((before, after), (2, 0));
}
