//! Reading .c2d files: a whole one, and ones that are damaged or made to do harm.
use gantry_cam::c2d::Project;
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::io::Write;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// A place for one test's file, away from the other tests.
fn file(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gantry-c2d-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join(name);
    let _ = std::fs::remove_file(&p);
    p
}

fn zip(text: &[u8]) -> Vec<u8> {
    let mut z = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::fast());
    z.write_all(text).unwrap();
    z.finish().unwrap()
}

fn square(id: &str, x: f64) -> Value {
    json!({
        "id": id, "geometryType": "path", "position": [x, 0.0],
        "points": [[0.0, 0.0], [20.0, 0.0], [20.0, 20.0], [0.0, 20.0], [0.0, 0.0]],
        "point_type": [0, 1, 1, 1, 4], "layer": { "name": "Cut", "uuid": "L1" },
    })
}

/// A design with two squares and a contour around the first.
fn design(name: &str) -> (PathBuf, Connection) {
    let path = file(name);
    let db = Connection::open(&path).unwrap();
    db.execute_batch("create table params(key text, value text); create table items(id integer primary key, type text, data blob);").unwrap();
    for (k, v) in [("width", "300"), ("height", "200.5"), ("thickness", "18"), ("material", "Oak"), ("retract", "inf")] {
        db.execute("insert into params values (?1, ?2)", params![k, v]).unwrap();
    }
    let contour = json!({
        "type": "contour", "name": "Outside", "enabled": true, "toolpath_group": "G1", "elements": [{ "uuid": "a" }],
        "end_depth": "18.000", "tool": { "number": 201, "diameter": 6.35, "type": 0 },
    });
    for (kind, v) in [("element", square("a", 0.0)), ("element", square("b", 50.0)), ("toolpath_group", json!({ "uuid": "G1", "enabled": true })), ("toolpath", contour)] {
        db.execute("insert into items(type, data) values (?1, ?2)", params![kind, zip(v.to_string().as_bytes())]).unwrap();
    }
    (path, db)
}

#[test]
fn a_design_is_read_whole() {
    let (path, db) = design("whole.c2d");
    // Things RouterCraft has no use for don't disturb it.
    db.execute("insert into items(type, data) values ('stock_model', ?1)", params![zip(&[1, 2, 3])]).unwrap();
    // A size kept as a number is a size all the same.
    db.execute("create table old as select * from params", []).unwrap();
    db.execute_batch("drop table params; create table params(key, value); insert into params select key, case key when 'width' then 300.25 else value end from old;").unwrap();
    drop(db);
    let p = Project::open(&path).unwrap();
    assert_eq!((p.width, p.height, p.thickness, p.material.as_str()), (300.25, 200.5, 18.0, "Oak"));
    assert_eq!(p.retract, 6.35, "a height that isn't a number is not used");
    assert_eq!(p.elements.len(), 2);
    assert_eq!(p.toolpaths.len(), 1);
    assert!(p.toolpaths[0].enabled);
    assert_eq!(p.shapes_for(&p.toolpaths[0]).len(), 1);
    assert!(p.warnings.is_empty(), "{:?}", p.warnings);
}

#[test]
fn what_cannot_be_read_is_said() {
    let (path, db) = design("parts.c2d");
    let good = zip(square("c", 100.0).to_string().as_bytes());
    db.execute("insert into items(type, data) values ('element', ?1)", params![&good[..good.len() / 2]]).unwrap();
    db.execute("insert into items(type, data) values ('toolpath', null)", []).unwrap();
    drop(db);
    let p = Project::open(&path).unwrap();
    assert_eq!((p.elements.len(), p.toolpaths.len()), (2, 1));
    assert_eq!(p.warnings, ["A shape in this file is damaged, so it was left out.", "A toolpath in this file is damaged, so it was left out."]);
}

#[test]
fn a_file_cut_short_does_not_pass_for_a_design() {
    let (path, db) = design("short.c2d");
    // Enough shapes for a file of many pages, then the last third of it is gone.
    for i in 0..3000 {
        db.execute("insert into items(type, data) values ('element', ?1)", params![zip(square(&format!("s{i}"), i as f64).to_string().as_bytes())]).unwrap();
    }
    drop(db);
    assert_eq!(Project::open(&path).unwrap().elements.len(), 3002);
    let whole = std::fs::read(&path).unwrap();
    std::fs::write(&path, &whole[..whole.len() * 2 / 3]).unwrap();
    let e = Project::open(&path).unwrap_err();
    assert!(e.contains("is damaged"), "{e}");
}

#[test]
fn another_kind_of_database_is_not_a_design() {
    let path = file("other.c2d");
    Connection::open(&path).unwrap().execute_batch("create table notes(id integer primary key, text text);").unwrap();
    let e = Project::open(&path).unwrap_err();
    assert!(e.contains("doesn't look like a Carbide Create file"), "{e}");
}

/// The file decides what `items` and `params` are, so they can also be questions without an end.
#[test]
fn a_design_that_never_ends_is_given_up() {
    let endless = "with recursive c(x) as (select 1 union all select x + 1 from c)";
    for (name, bad) in [
        ("rows.c2d", format!("drop table items; create view items as {endless} select x as id, 'element' as type, x as data from c;")),
        ("params.c2d", format!("drop table params; create view params as {endless} select 'width' as key, x as value from c;")),
        ("silent.c2d", format!("drop table params; create view params as {endless} select 'width' as key, x as value from c where x < 0;")),
        ("big.c2d", "drop table params; create view params as select 'width' as key, zeroblob(900000000) as value;".to_string()),
    ] {
        let (path, db) = design(name);
        db.execute_batch(&bad).unwrap();
        drop(db);
        let t = Instant::now();
        let e = Project::open(&path).unwrap_err();
        assert!(e.contains("far more than a design"), "{name}: {e}");
        assert!(t.elapsed() < Duration::from_secs(20), "{name} took {:?}", t.elapsed());
    }
}

#[test]
fn a_row_made_to_fill_the_memory_is_left_out() {
    let (path, db) = design("bomb.c2d");
    let mut z = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::fast());
    z.write_all(b"{\"points\": [").unwrap();
    let much = vec![b' '; 1 << 20];
    for _ in 0..130 {
        z.write_all(&much).unwrap();
    }
    db.execute("insert into items(type, data) values ('element', ?1)", params![z.finish().unwrap()]).unwrap();
    drop(db);
    let p = Project::open(&path).unwrap();
    assert_eq!(p.elements.len(), 2);
    assert_eq!(p.warnings, ["A shape in this file is too big to read, so it was left out."]);
}
