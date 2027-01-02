//! `node:sqlite` runs on V8, and only a program that imports it gets a runtime with SQLite in it.
//! Needs the V8 archive (`RUSTY_V8_ARCHIVE`), which CI's thaw-v8 job has; elsewhere this does nothing.

use std::process::Command;

#[test]
fn node_sqlite_runs_on_v8() {
    if !cfg!(all(target_os = "linux", target_arch = "x86_64"))
        || std::env::var_os("RUSTY_V8_ARCHIVE").is_none()
    {
        return;
    }
    let dir = std::env::temp_dir().join(format!("thaw-cli-node-sqlite-v8-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("main.ts"),
        r#"import { DatabaseSync } from 'node:sqlite';
function main(): void {
  const db = new DatabaseSync(':memory:');
  db.exec('create table t(id integer primary key, name text unique, data blob)');
  const insert = db.prepare('insert into t (name, data) values (?, ?)');
  const first = insert.run('ann', new Uint8Array([1, 2, 3]));
  console.log(first.changes, first.lastInsertRowid);
  try { insert.run('ann', null); } catch (e: any) { console.log(e.code, e.errcode, e.errstr, e.message); }
  const row: any = db.prepare('select name, data from t').get();
  console.log(row.name, row.data);
  for (const r of db.prepare('select id from t').iterate() as any) console.log(r.id);
  const big = db.prepare('select 9007199254740993 as n');
  big.setReadBigInts(true);
  console.log(big.all()[0].n);
  db.close();
  console.log(db.isOpen);
}
"#,
    )
    .unwrap();
    // what Node 22 prints for the same program
    let expected =
        "1 1\nERR_SQLITE_ERROR 2067 constraint failed UNIQUE constraint failed: t.name\n\
                    ann Uint8Array(3) [ 1, 2, 3 ]\n1\n9007199254740993n\nfalse\n";
    let app = dir.join("app");
    let build = Command::new(env!("CARGO_BIN_EXE_thaw"))
        .args(["build", "main.ts", "--engine=v8", "-o"])
        .arg(&app)
        .current_dir(&dir)
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&build.stderr);
    assert!(build.status.success(), "{log}");
    assert!(!log.contains("not available yet"), "{log}");
    let run = Command::new(&app).current_dir(&dir).output().unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout), expected);

    // without --engine, too
    let build = Command::new(env!("CARGO_BIN_EXE_thaw"))
        .args(["build", "main.ts", "-o"])
        .arg(&app)
        .current_dir(&dir)
        .env_remove("THAW_ENGINE")
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let ldd = Command::new("ldd").arg(&app).output().unwrap();
    let ldd = String::from_utf8_lossy(&ldd.stdout);
    let library = ldd
        .lines()
        .find(|line| line.contains("libthaw_rt_v8"))
        .and_then(|line| line.split_whitespace().nth(2))
        .unwrap_or_else(|| panic!("not on the V8 runtime: {ldd}"));
    let library = std::fs::read(library).unwrap();
    assert!(
        library
            .windows(15)
            .any(|window| window == b"SQLite format 3"),
        "SQLite not linked"
    );
    let _ = std::fs::remove_dir_all(dir);
}
