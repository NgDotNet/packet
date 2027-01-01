use packet_core::*;
use packet_core::store::Store;
use std::path::PathBuf;

fn tmp(n: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("pk-review-{n}-{}", new_id()));
    std::fs::create_dir_all(&p).unwrap();
    p
}
fn secret(k: &str, v: &str) -> Variable { Variable { key: k.into(), value: v.into(), secret: true, ..Default::default() } }

#[test]
fn deleting_one_environment_blinds_conflict_detection_for_others() {
    let root = tmp("envdel");
    let (s, _) = Store::open(&root).unwrap();
    let a = Environment { name: "a".into(), ..Default::default() };
    let b = Environment { name: "b".into(), variables: vec![Variable { key: "k".into(), value: "mine".into(), ..Default::default() }], ..Default::default() };
    s.save_environment(&a).unwrap();
    s.save_environment(&b).unwrap();
    let f = root.join("environments/b.yaml");
    std::fs::write(&f, std::fs::read_to_string(&f).unwrap().replace("mine", "OUTSIDE EDIT")).unwrap();
    s.delete_environment(&a.id).unwrap();
    let r = s.save_environment(&b); // b is the app's stale copy
    assert!(r.is_err(), "saved over the outside edit; file now:\n{}", std::fs::read_to_string(&f).unwrap());
}

#[test]
fn foreign_json_files_are_taken_by_migration() {
    let root = tmp("foreign");
    std::fs::create_dir_all(root.join("collections")).unwrap();
    std::fs::create_dir_all(root.join("environments")).unwrap();
    std::fs::write(root.join("collections/package.json"), r#"{"scripts":{"x":"y"},"dependencies":{}}"#).unwrap();
    std::fs::write(root.join("environments/tsconfig.json"), r#"{"compilerOptions":{}}"#).unwrap();
    let (s, ws) = Store::open(&root).unwrap();
    println!("collections {:?} envs {:?} problems {:?}", ws.collections.iter().map(|c| &c.name).collect::<Vec<_>>(), ws.environments.iter().map(|c| &c.name).collect::<Vec<_>>(), s.problems());
    assert!(root.join("collections/package.json").exists(), "package.json was moved away");
}

#[test]
fn merge_conflicted_globals_and_workspace_json() {
    let root = tmp("merge");
    let (s, mut ws) = Store::open(&root).unwrap();
    ws.globals = vec![secret("token", "hunter2")];
    s.save_misc(&ws).unwrap();
    let meta = root.join("workspace.json");
    let t = std::fs::read_to_string(&meta).unwrap();
    std::fs::write(&meta, format!("<<<<<<< HEAD\n{t}=======\n{t}>>>>>>> other\n")).unwrap();
    let (s, ws) = Store::open(&root).unwrap();
    println!("after conflict marker: globals={:?} problems={:?}", ws.globals, s.problems());
    assert_eq!(ws.globals[0].value, "hunter2", "secret lost, problems: {:?}", s.problems());
}

#[test]
fn plain_backup_holds_no_secrets() {
    let root = tmp("backup");
    let (s, _) = Store::open(&root).unwrap();
    std::fs::write(root.join("datasets.json"), r#"[{"url":"postgres://u:DBPASSWORD@h/db"}]"#).unwrap();
    std::fs::write(root.join("environments/p.yaml"), "id: e1\nname: p\nvariables:\n- key: t\n  value: HANDWRITTEN\n  secret: true\n").unwrap();
    let z = s.backup_zip(false).unwrap();
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(z)).unwrap();
    let mut leaked = vec![];
    for i in 0..z.len() {
        let mut e = z.by_index(i).unwrap();
        let mut t = String::new();
        std::io::Read::read_to_string(&mut e, &mut t).unwrap();
        for m in ["DBPASSWORD", "HANDWRITTEN"] { if t.contains(m) { leaked.push((m, e.name().unwrap().into_owned())); } }
    }
    assert!(leaked.is_empty(), "{leaked:?}");
}

#[cfg(unix)]
#[test]
fn history_symlink_is_followed() {
    let root = tmp("hist");
    let victim = tmp("victim").join("zshrc");
    std::fs::write(&victim, "export A=1\n").unwrap();
    std::os::unix::fs::symlink(&victim, root.join("history.jsonl")).unwrap();
    let (s, _) = Store::open(&root).unwrap();
    let h = HistoryEntry { id: new_id(), at_ms: 0, request: Request::default(), status: None, total_ms: 0.0, response: None };
    s.append_history(&h).unwrap();
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "export A=1\n", "appended through the link");
}

#[cfg(unix)]
#[test]
fn dotenv_symlink_is_followed() {
    let root = tmp("envlink");
    let victim = tmp("victim2").join("credentials");
    std::fs::write(&victim, "[default]\naws_secret_access_key = SUPERSECRET\n").unwrap();
    std::os::unix::fs::symlink(&victim, root.join(".env")).unwrap();
    let (_s, ws) = Store::open(&root).unwrap();
    assert!(ws.dotenv.is_empty(), "read through link: {:?}", ws.dotenv);
}

#[test]
fn copied_workspace_shares_the_vault() {
    let root = tmp("orig");
    let (s, mut ws) = Store::open(&root).unwrap();
    ws.globals = vec![secret("token", "hunter2")];
    s.save_misc(&ws).unwrap();
    let copy = tmp("copy");
    assert!(std::process::Command::new("cp").arg("-R").arg(root.join(".")).arg(&copy).status().unwrap().success());
    let (s2, mut w2) = Store::open(&copy).unwrap();
    w2.globals.clear();
    s2.save_misc(&w2).unwrap();
    let (_, ws) = Store::open(&root).unwrap();
    assert_eq!(ws.globals[0].value, "hunter2", "deleting in the copy removed the original's secret");
}
