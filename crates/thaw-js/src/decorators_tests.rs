//! Decorators: they run, in order, with the right `(value, context)`, and their results take effect.
use super::*;

fn run(src: &str) -> String {
    let mut it = Interp::new();
    let v = it.run_sloppy(src).unwrap_or_else(|e| match e {
        Ctl::Throw(v) => panic!("threw {}", it.to_str(&v)),
        _ => panic!("stray"),
    });
    it.to_str(&v).to_string()
}

#[test]
fn decorators_are_called_with_value_and_context_in_source_order() {
    let out = run(
        "var r = [];\
         function d(n) { return function (v, c) { r.push(n + ':' + c.kind + ':' + String(c.name) + ':' + c.static + ':' + c.private + ':' + typeof c.addInitializer + ':' + typeof c.metadata); }; }\
         class A { @d('m') m() {} @d('f') f = 1; @d('a') accessor a = 2; @d('g') get g() { return 1; } @d('sm') static sm() {} @d('p') #p() {} }\
         @d('c') class B {}\
         r.join('|')",
    );
    assert_eq!(
        out,
        "m:method:m:false:false:function:object|f:field:f:false:false:function:object|a:accessor:a:false:false:function:object|g:getter:g:false:false:function:object|sm:method:sm:true:false:function:object|p:method:#p:false:true:function:object|c:class:B:undefined:undefined:function:object"
    );
}

#[test]
fn decorator_results_replace_methods_fields_accessors_and_classes() {
    let out = run(
        "var out = [];\
         class A { @(f => function () { return 'r:' + f.call(this); }) m() { return 'm'; } \
                   @(() => v => v + 1) x = 1; \
                   @((t, c) => ({ get() { return t.get.call(this) * 10; }, init(v) { return v + 1; } })) accessor y = 2; \
                   @(f => function () { return 's:' + f.call(this); }) static sm() { return 'sm'; } \
                   @(f => function () { return 'p:' + f.call(this); }) #p() { return 'pm'; } \
                   callP() { return this.#p(); } }\
         var a = new A(); out.push(a.m(), a.x, a.y, A.sm(), a.callP());\
         @(c => class extends c { extra = 7; }) class D { base = 1; }\
         var d = new D(); out.push(d.base, d.extra, D.name === '' || D.name === 'D');\
         out.join()",
    );
    assert_eq!(out, "r:m,2,30,s:sm,p:pm,1,7,true");
}

#[test]
fn add_initializer_runs_before_the_fields_and_after_the_class() {
    let out = run(
        "var log = [];\
         class A { @((f, c) => { c.addInitializer(function () { log.push('inst:' + this.f); }); }) m() {} f = 'F'; \
                   @((f, c) => { c.addInitializer(function () { log.push('static'); }); }) static s() {} }\
         new A();\
         @((c, x) => { x.addInitializer(function () { log.push('class:' + (this === B)); }); }) class B { static t = log.push('st'); }\
         log.join()",
    );
    assert_eq!(out, "static,inst:undefined,st,class:true");
}

#[test]
fn a_decorator_returning_a_bad_value_is_a_type_error() {
    let out = run("var r = []; \
         try { class A { @(() => 5) m() {} } } catch (e) { r.push(e.name); } \
         try { class B { @(() => 5) f = 1; } } catch (e) { r.push(e.name); } \
         try { @(() => 5) class C {} } catch (e) { r.push(e.name); } \
         var late; class D { @((f, c) => { late = c; }) m() {} } \
         try { late.addInitializer(() => 0); r.push('no'); } catch (e) { r.push(e.name); } \
         r.join()");
    assert_eq!(out, "TypeError,TypeError,TypeError,TypeError");
}

#[test]
fn direct_eval_sees_accessor_private_names() {
    let mut it = Interp::new();
    let v = it
        .run_sloppy(
            "var out = [];\
             class C { accessor #acc = 7; get() { return eval('this.#acc'); } \
               bad() { return eval('this.#nope'); } }\
             var c = new C(); out.push(c.get()); \
             try { c.bad(); out.push('no'); } catch (e) { out.push(e.name); } \
             out.join()",
        )
        .expect("runs");
    assert_eq!(it.to_str(&v).to_string(), "7,SyntaxError");
}
