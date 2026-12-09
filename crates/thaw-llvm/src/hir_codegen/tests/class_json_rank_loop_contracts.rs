// The native-object JSON encoder orders keys with a loop, not generated code that grows with the field count.
// Expected output from node 22.

#[test]
fn json_encoding_of_a_sixty_class_chain_instance_does_not_unroll_the_key_order() {
    // Node-verified. The native-object JSON encoder emitted one copy of every field write per round of its
    // selection sort of the key ranks (cubic generated code in the field count); it is a loop now.
    let mut source = String::from("class C0 { v0: number = 0; }\n");
    for i in 1..60 {
        source.push_str(&format!("class C{i} extends C{} {{ v{i}: number = {i}; }}\n", i - 1));
    }
    source.push_str(
        "function main(): void {\n  const q = new C59();\n  const text = JSON.stringify(q);\n  console.log(text.length, text.slice(0, 30));\n  console.log(JSON.stringify([q, q]).length);\n}\n",
    );
    assert_eq!(
        compile_and_run(&source, "json_encoding_class_chain"),
        "521 {\"v0\":0,\"v1\":1,\"v2\":2,\"v3\":3,\"\n1045\n"
    );
}
