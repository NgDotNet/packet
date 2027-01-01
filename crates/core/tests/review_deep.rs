use packet_core::store::Store;
#[test]
fn deeply_nested_folders_open_on_a_worker_stack() {
    let root = std::env::temp_dir().join(format!("pkd{}", &packet_core::new_id()[24..]));
    std::fs::create_dir_all(root.join("collections/c")).unwrap();
    std::fs::write(root.join("collections/c/collection.yaml"), "id: c\nname: c\n").unwrap();
    let mut p = root.join("collections/c");
    let mut n = 0;
    while p.as_os_str().len() < 950 { p.push("a"); n += 1; }
    std::fs::create_dir_all(&p).unwrap();
    std::fs::write(p.join("r.yaml"), "id: r\nname: r\n").unwrap();
    println!("depth {n}");
    std::thread::Builder::new().stack_size(2 << 20).spawn(move || { let (s, w) = Store::open(&root).unwrap(); let c = &w.collections[0]; println!("loaded, problems {:?}; save {:?}", s.problems().len(), s.save_collection(c).map_err(|e| e.to_string())); }).unwrap().join().unwrap();
}
