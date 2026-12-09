// The typed enumerators of a class instance whose fields are nullable keep working (and keep listing only the
// declared fields) next to the any-alias extras support. Expected output from node 22.

#[test]
fn enumerating_a_class_instance_with_nullable_fields_matches_node() {
    // A nullable, optional or any field makes the element type of Object.values/entries a union with no decoding
    // from a bare Json value, so those results stay on the declared fields; the keys still follow the alias.
    let source = r##"
class H { j: any = 1; nl!: number | null; ns: string | null = null; k: number = 2; }
function main(): void {
  const h = new H();
  console.log(Object.keys(h).join(), JSON.stringify(Object.values(h)), JSON.stringify(Object.entries(h)));
  h.nl = 4;
  console.log(JSON.stringify(Object.values(h)), JSON.stringify(Object.entries(h)));
  const p: any = h; p.extra = 1;
  console.log(Object.keys(h).join(), Object.hasOwn(h, 'extra'));
}
"##;
    assert_eq!(
        compile_and_run(source, "class_alias_extras_nullable"),
        r##"j,nl,ns,k [1,null,null,2] [["j",1],["nl",null],["ns",null],["k",2]]
[1,4,null,2] [["j",1],["nl",4],["ns",null],["k",2]]
j,nl,ns,k,extra true
"##
    );
}
