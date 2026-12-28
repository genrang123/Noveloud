use anyhow::Result;
use reader_storage::{editing::DirectionEdits, open_project};
use rusqlite::Connection;
use std::fs;

fn capture(changes: &str) -> Result<DirectionEdits> {
    let workspace = tempfile::tempdir()?;
    let root = workspace.path().join("Books/Scenes");
    let runs = root.join(".project-runs");
    fs::create_dir_all(&runs)?;
    fs::File::create(root.join(".project.lock"))?;
    let catalog = Connection::open(runs.join("catalog.sqlite3"))?;
    catalog.execute_batch(include_str!("../../importer/src/catalog.sql"))?;
    catalog.execute_batch("INSERT INTO metadata VALUES('project_title','Scenes')")?;
    drop(catalog);

    let old = Connection::open(root.join("project.db"))?;
    let staged = Connection::open_in_memory()?;
    // Chapter 90 precedes chapter 10 in reading order.
    for db in [&old, &staged] {
        db.execute_batch(include_str!("../../importer/src/project-v12.sql"))?;
        db.execute_batch(
            "INSERT INTO settings VALUES ('novel_id','test'),('project_title','Scenes'),
                ('native_workspace','analysis-v1'),('native_production',hex(zeroblob(32))),
                ('target_language','vi'),('source_language','en');
             INSERT INTO volumes VALUES
                (1,'One','a.txt','source/a.txt',printf('%064x',1)),
                (2,'Two','b.txt','source/b.txt',printf('%064x',2));
             INSERT INTO chapters(id,volume_id,title,text,included) VALUES
                (90,1,'First','abcdef',1),(10,2,'Second','abcdef',1);",
        )?;
    }
    old.execute_batch(
        "INSERT INTO characters(id,name,public_id) VALUES (1,'Mai','char_mai');
         INSERT INTO spans(chapter,start,end,role) VALUES
            (90,0,3,'narrator'),(90,3,6,'narrator'),(10,0,3,'narrator'),(10,3,6,'narrator');
         INSERT INTO address_rules(version,speaker,target_kind,scope,chapter,start_offset,
                                   end_offset,self_term,approved) VALUES
            ('vi',1,'group','default',NULL,NULL,NULL,'fallback',1),
            ('vi',1,'group','from_marker',90,3,NULL,'previous',1),
            ('vi',1,'group','from_marker',10,0,NULL,'early',1),
            ('vi',1,'group','from_marker',10,3,NULL,'late',1),
            ('vi',1,'group','scene',90,0,3,'first',1),
            ('vi',1,'group','scene',10,0,6,'wide',1),
            ('vi',1,'group','scene',10,3,6,'narrow',1),
            ('vi',1,'group','scene',10,0,3,'unapproved',0);",
    )?;
    old.execute_batch(changes)?;
    drop(old);
    open_project(&root)?.direction_edits(workspace.path(), &staged)
}

#[test]
fn scenes_match_by_id_while_markers_follow_reading_order() -> Result<()> {
    let edits = capture("")?;
    let preferences = |chapter| {
        edits
            .preferences(chapter)
            .into_iter()
            .map(|p| (p.self_term, p.start, p.end))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        preferences(90),
        [
            ("first".into(), 0, Some(3)),
            ("previous".into(), 3, None),
            ("fallback".into(), 0, None),
        ]
    );
    assert_eq!(
        preferences(10),
        [
            ("narrow".into(), 3, Some(6)),
            ("wide".into(), 0, Some(6)),
            ("late".into(), 3, None),
            ("early".into(), 0, None),
            ("previous".into(), 0, None),
            ("fallback".into(), 0, None),
        ]
    );
    assert!(preferences(99).is_empty());
    Ok(())
}

#[test]
fn invalid_scene_boundaries_and_ambiguous_speakers_fail_capture() {
    let boundary = capture("UPDATE address_rules SET end_offset=5 WHERE self_term='narrow'");
    assert_eq!(
        boundary.unwrap_err().to_string(),
        "Address rule boundary changed"
    );
    let ambiguous = capture(
        "DELETE FROM address_rules WHERE scope<>'scene';
         INSERT INTO characters(name) VALUES ('Mai');",
    );
    assert_eq!(
        ambiguous.unwrap_err().to_string(),
        "Ambiguous character identity"
    );
}
