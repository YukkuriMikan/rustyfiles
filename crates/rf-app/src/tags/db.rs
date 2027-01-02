//! The in-memory TagStore serves the UI. A single worker owns the SQLite
//! connection, preserving edit order without performing file I/O in GPUI.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use anyhow::{Context as _, Result, ensure};
use futures::channel::oneshot;
use gpui::{App, Global};
use rf_core::navtree::norm;
use rf_core::tags::{TagDef, TagStore, Tagged};
use rf_win::tag_identity::{Identity, Lookup, Volumes};
use rusqlite::{Connection, Transaction, TransactionBehavior, params};
use super::Tags;

const SCHEMA: &str = "
CREATE TABLE catalog (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    next_id INTEGER NOT NULL, revision INTEGER NOT NULL
);
INSERT INTO catalog VALUES (1,1,0);
CREATE TABLE tags (
    id INTEGER PRIMARY KEY, name TEXT NOT NULL, color INTEGER NOT NULL,
    parent INTEGER REFERENCES tags(id) DEFERRABLE INITIALLY DEFERRED, position INTEGER NOT NULL
);
CREATE TABLE items (
    path_key TEXT PRIMARY KEY NOT NULL, path TEXT NOT NULL,
    volume INTEGER, file_id INTEGER,
    CHECK((volume IS NULL) = (file_id IS NULL))
);
CREATE INDEX by_identity ON items(volume, file_id) WHERE file_id IS NOT NULL;
CREATE TABLE assignments (
    path_key TEXT NOT NULL REFERENCES items(path_key) ON DELETE CASCADE,
    tag_id INTEGER NOT NULL REFERENCES tags(id) DEFERRABLE INITIALLY DEFERRED,
    position INTEGER NOT NULL, PRIMARY KEY(path_key, tag_id)
);
CREATE INDEX by_tag ON assignments(tag_id, path_key);
PRAGMA user_version = 1;";

const FOLDERS: &str = "
CREATE TABLE tag_folders (
    tag_id INTEGER NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
    position INTEGER NOT NULL, path TEXT NOT NULL, PRIMARY KEY(tag_id, position)
);
PRAGMA user_version = 2;";

const FAVORITES: &str = "
ALTER TABLE items ADD COLUMN favorite INTEGER NOT NULL DEFAULT 0 CHECK(favorite IN (0,1));
PRAGMA user_version = 3;";

const SMART: &str = "
CREATE TABLE smart_folders(id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE, favorites INTEGER NOT NULL, days INTEGER);
CREATE TABLE smart_terms(folder INTEGER NOT NULL REFERENCES smart_folders(id) ON DELETE CASCADE,
    position INTEGER NOT NULL, op TEXT NOT NULL, tag INTEGER NOT NULL REFERENCES tags(id) DEFERRABLE INITIALLY DEFERRED,
    PRIMARY KEY(folder,position));
PRAGMA user_version = 4;";

fn write_smart(tx: &Transaction<'_>, store: &TagStore) -> Result<()> {
    use rf_core::tags::Join;
    tx.execute("DELETE FROM smart_folders", [])?;
    for (i, s) in store.smart.iter().enumerate() {
        tx.execute("INSERT INTO smart_folders VALUES(?1,?2,?3,?4)", params![i as i64, s.name, s.favorites, s.days])?;
        for (j, (op, id)) in s.terms.iter().enumerate() {
            let op = match op { Join::Or => "or", Join::And => "and", Join::Not => "not" };
            tx.execute("INSERT INTO smart_terms VALUES(?1,?2,?3,?4)", params![i as i64, j as i64, op, id])?;
        }
    }
    Ok(())
}

// SQLite writes a consistent standalone copy even with a WAL. A partial
// export is never counted as a daily backup or used to expire older ones.
fn backup(db: &Connection, dir: &Path, date: chrono::NaiveDate) -> Result<()> {
    let root = dir.join("tag-backups");
    std::fs::create_dir_all(&root)?;
    let dest = root.join(format!("tags-{date}.sqlite3"));
    if dest.is_file() { return Ok(()); }
    let temp = root.join(format!(".tags-{date}-{}-{}.tmp", std::process::id(), chrono::Utc::now().timestamp_micros()));
    db.execute("VACUUM INTO ?1", [temp.to_str().context("Invalid backup path")?])?;
    let copy = Connection::open_with_flags(&temp, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    ensure!(copy.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))? == "ok", "Invalid backup");
    drop(copy);
    std::fs::rename(&temp, &dest)?;
    let mut owned: Vec<_> = std::fs::read_dir(&root)?.flatten().filter_map(|entry| {
        let name = entry.file_name().into_string().ok()?;
        let day = name.strip_prefix("tags-")?.strip_suffix(".sqlite3")?.parse::<chrono::NaiveDate>().ok()?;
        (day <= date && name == format!("tags-{day}.sqlite3") && entry.file_type().ok()?.is_file()).then_some((day, entry.path()))
    }).collect();
    owned.sort_unstable();
    for (_, path) in owned.into_iter().rev().skip(7) { std::fs::remove_file(path)?; }
    Ok(())
}

type Ids = BTreeMap<String, Identity>;

struct Catalog {
    db: Connection,
    store: TagStore,
    ids: Ids,
    revision: i64,
}

fn legacy(dir: &Path) -> Result<TagStore> {
    match rf_core::read_config(&dir.join("tags.json")) {
        Ok(text) => Ok(TagStore::decode(&text)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(TagStore::default()),
        Err(e) => Err(e.into()),
    }
}

fn write_item(tx: &Transaction<'_>, key: &str, item: &Tagged, id: Option<Identity>) -> Result<()> {
    // Store the bit pattern of the unsigned NTFS index in SQLite's signed INTEGER.
    let path = item.path.to_str().context("Invalid Unicode in tagged path")?;
    tx.prepare_cached("INSERT INTO items(path_key,path,volume,file_id,favorite) VALUES (?1,?2,?3,?4,?5)")?.execute(params![
        key, path, id.map(|i| i.volume), id.map(|i| i.index as i64), item.favorite,
    ])?;
    let mut add = tx.prepare_cached("INSERT INTO assignments VALUES (?1,?2,?3)")?;
    for (position, tag) in item.tags.iter().enumerate() {
        add.execute(params![key, tag, position as i64])?;
    }
    Ok(())
}

fn write_defs(tx: &Transaction<'_>, store: &TagStore) -> Result<()> {
    tx.execute("DELETE FROM tags", [])?;
    let mut add = tx.prepare_cached("INSERT INTO tags VALUES (?1,?2,?3,?4,?5)")?;
    let mut link = tx.prepare_cached("INSERT INTO tag_folders VALUES (?1,?2,?3)")?;
    for (position, d) in store.defs.iter().enumerate() {
        add.execute(params![d.id, d.name, d.color, store.parent(d.id), position as i64])?;
        for (i, path) in store.folders(d.id).iter().enumerate() {
            link.execute(params![d.id, i as i64, path.to_str().context("Invalid Unicode in tag folder")?])?;
        }
    }
    Ok(())
}

impl Catalog {
    fn open(dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(dir)?;
        let mut db = Connection::open(dir.join("tags.sqlite3"))?;
        db.busy_timeout(std::time::Duration::from_secs(3))?;
        db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA trusted_schema=OFF;")?;
        let old: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if (1..4).contains(&old) { backup(&db, dir, chrono::Local::now().date_naive())?; }
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version: i64 = tx.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        ensure!((0..=4).contains(&version), "Unsupported tag database version {version}");
        if version == 0 { tx.execute_batch(SCHEMA)?; }
        if version < 2 { tx.execute_batch(FOLDERS)?; }
        if version < 3 { tx.execute_batch(FAVORITES)?; }
        if version < 4 { tx.execute_batch(SMART)?; }
        if version == 0 {
            // The schema and the import commit together. Never modify or re-import
            // the old JSON, including after all tags have intentionally been removed.
            let old = legacy(dir)?;
            write_defs(&tx, &old)?;
            write_smart(&tx, &old)?;
            let mut volumes = Volumes::default();
            for (key, item) in &old.items {
                write_item(&tx, key, item, volumes.identity(&item.path))?;
            }
            tx.execute("UPDATE catalog SET next_id=?1", [old.next_id])?;
        }
        let mut store = TagStore::default();
        let (next, revision) = tx.query_row("SELECT next_id, revision FROM catalog WHERE singleton=1", [], |r| Ok((r.get(0)?,r.get(1)?)))?;
        store.next_id = next;
        store.defs.clear();
        let mut parents = Vec::new();
        {
            let mut stmt = tx.prepare("SELECT id, name, color, parent FROM tags ORDER BY position")?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let id = r.get(0)?;
                store.defs.push(TagDef { id, name: r.get(1)?, color: r.get(2)? });
                if let Some(parent) = r.get::<_, Option<u32>>(3)? { parents.push((id, parent)); }
            }
        }
        for (id, parent) in parents {
            ensure!(store.set_parent(id, Some(parent)), "Invalid tag hierarchy");
        }
        {
            let mut stmt = tx.prepare("SELECT tag_id, path FROM tag_folders ORDER BY tag_id, position")?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                ensure!(store.link_folder(r.get(0)?, PathBuf::from(r.get::<_, String>(1)?)), "Invalid tag folder");
            }
        }
        {
            use rf_core::tags::{Join, SmartFolder};
            let mut folders = tx.prepare("SELECT id,name,favorites,days FROM smart_folders ORDER BY id")?;
            let mut terms = tx.prepare("SELECT op,tag FROM smart_terms WHERE folder=?1 ORDER BY position")?;
            let mut rows = folders.query([])?;
            while let Some(row) = rows.next()? {
                let mut s = SmartFolder { name: row.get(1)?, favorites: row.get(2)?, days: row.get(3)?, terms: Vec::new() };
                let mut query = terms.query([row.get::<_, i64>(0)?])?;
                while let Some(t) = query.next()? {
                    let op = match t.get::<_, String>(0)?.as_str() {
                        "and" => Join::And, "or" => Join::Or, "not" => Join::Not,
                        _ => anyhow::bail!("Invalid smart folder operator"),
                    };
                    s.terms.push((op, t.get(1)?));
                }
                store.smart.push(s);
            }
        }
        let mut ids = Ids::new();
        {
            let mut stmt = tx.prepare("SELECT path_key,path,volume,file_id,tag_id,favorite
                FROM items JOIN assignments USING(path_key) ORDER BY path_key, position")?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let key: String = r.get(0)?;
                if let Some(volume) = r.get(2)? {
                    ids.insert(key.clone(), Identity { volume, index: r.get::<_, i64>(3)? as u64 });
                }
                let path = PathBuf::from(r.get::<_, String>(1)?);
                ensure!(norm(&path) == key, "Invalid tag path key");
                let favorite = r.get(5)?;
                store.items.entry(key).or_insert_with(|| Tagged { path, tags: Vec::new(), favorite }).tags.push(r.get(4)?);
            }
        }
        tx.commit()?;
        Ok(Self { db, store, ids, revision })
    }

    fn save(&mut self, store: TagStore) -> Result<()> {
        let mut volumes = Volumes::default();
        let mut changes = Vec::new();
        for (key, item) in &store.items {
            // A star changes neither the identity nor the assignments. Do not
            // reopen a network file or lose an offline drive's existing ID.
            if !self.store.items.get(key).is_some_and(|old| old.path == item.path && old.tags == item.tags) {
                changes.push((key, item, volumes.identity(&item.path)));
            }
        }
        let tx = self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Reject stale writers (another instance using the same portable folder).
        ensure!(tx.execute("UPDATE catalog SET next_id=?1,revision=revision+1 WHERE revision=?2",
            params![store.next_id, self.revision])? == 1, "Tag database changed in another process. Restart RustyFiles.");
        if store.defs != self.store.defs || store.defs.iter().any(|d|
            store.parent(d.id) != self.store.parent(d.id) || store.folders(d.id) != self.store.folders(d.id)
        ) {
            write_defs(&tx, &store)?;
        }
        if store.smart != self.store.smart { write_smart(&tx, &store)?; }
        {
            let mut delete = tx.prepare_cached("DELETE FROM items WHERE path_key=?1")?;
            let mut star = tx.prepare_cached("UPDATE items SET favorite=?1 WHERE path_key=?2")?;
            for (key, old) in &self.store.items {
                match store.items.get(key) {
                    Some(item) if old.path == item.path && old.tags == item.tags => {
                        if old.favorite != item.favorite { star.execute(params![item.favorite, key])?; }
                    }
                    _ => { delete.execute([key])?; }
                }
            }
        }
        for (key, item, id) in &changes { write_item(&tx, key, item, *id)?; }
        tx.commit()?;
        self.ids.retain(|k, _| store.items.contains_key(k));
        for (key, _, id) in changes {
            self.ids.remove(key);
            if let Some(id) = id { self.ids.insert(key.clone(), id); }
        }
        self.store = store;
        self.revision += 1;
        Ok(())
    }

    // Only look up tagged objects. Resolve an entire snapshot before moving any
    // entry: two objects may have traded names while the manager was closed.
    #[cfg(test)]
    fn resolve(&self) -> Option<TagStore> { self.resolve_while(|| true) }

    fn resolve_while(&self, requested: impl Fn() -> bool) -> Option<TagStore> {
        let mut volumes = Volumes::default();
        let mut updates = Vec::new();
        for (key, id) in &self.ids {
            if !requested() { return None; }
            let original = &self.store.items[key].path;
            match volumes.resolve(original, *id) {
                Lookup::At(path) if path != *original => updates.push((key, Some(path))),
                Lookup::Detached => updates.push((key, None)),
                _ => {}
            }
        }
        if updates.is_empty() { return None; }
        let mut new = self.store.clone();
        for (key, _) in &updates { new.items.remove(*key); }
        for (key, path) in updates {
            if let Some(path) = path {
                let mut entry = self.store.items[key].clone();
                entry.path = path;
                new.items.insert(norm(&entry.path), entry);
            }
        }
        Some(new)
    }
}

type Saved = Box<dyn FnOnce(Result<(), String>) + Send>;

enum Job {
    Save(std::sync::Arc<TagStore>, Saved),
    Resolve(bool, oneshot::Sender<Result<Option<TagStore>, String>>),
    Drain(oneshot::Sender<()>),
}

pub struct Service {
    tx: mpsc::Sender<Job>,
    generation: u64,
}

impl Global for Service {}

pub fn start() -> (Tags, Service) {
    let (tx, rx) = mpsc::channel();
    let (ready, load) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut db = super::path().context("No tag directory")
            .and_then(|path| Catalog::open(path.parent().context("Missing settings directory")?));
        if let Err(e) = &db { log::error!("Cannot open tag catalog: {e:#}"); }
        let _ = ready.send(db.as_ref().map(|db| db.store.clone()).unwrap_or_default());
        let mut error = db.as_ref().err().map(|e| e.to_string());
        let mut last_backup = None;
        loop {
            let today = chrono::Local::now().date_naive();
            if last_backup != Some(today) && let Ok(db) = &db
                && let Some(path) = super::path() && let Some(dir) = path.parent()
            {
                if let Err(e) = backup(&db.db, dir, today) { log::warn!("Tag backup: {e:#}"); }
                last_backup = Some(today);
            }
            let job = match rx.recv_timeout(std::time::Duration::from_secs(3600)) {
                Ok(job) => job,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            };
            match job {
                Job::Save(store, done) => {
                    let result = match &mut db {
                        Ok(db) => db.save((*store).clone()).map_err(|e| e.to_string()),
                        Err(e) => Err(e.to_string()),
                    };
                    error = result.as_ref().err().cloned();
                    if let Err(e) = &result { log::error!("Cannot persist tags: {e}"); }
                    done(result);
                }
                Job::Resolve(paths, reply) => {
                    if reply.is_canceled() { continue; }
                    let resolved = match &error {
                        Some(e) => Err(e.clone()),
                        None if !paths => Ok(None),
                        None => Ok(db.as_ref().ok().and_then(|catalog| catalog.resolve_while(|| !reply.is_canceled()))),
                    };
                    let _ = reply.send(resolved);
                }
                Job::Drain(reply) => { let _ = reply.send(()); }
            }
        }
    });
    (Tags(load.recv().unwrap_or_default().into()), Service { tx, generation: 0 })
}

pub fn install((tags, service): (Tags, Service), cx: &mut App) {
    cx.set_global(service);
    cx.set_global(tags);
    cx.on_app_quit(|cx| {
        let (tx, rx) = oneshot::channel();
        let _ = cx.global::<Service>().tx.send(Job::Drain(tx));
        async move { let _ = rx.await; }
    }).detach();
}

pub fn save(cx: &mut App, store: std::sync::Arc<TagStore>, done: Saved) {
    let service = cx.global_mut::<Service>();
    service.generation += 1;
    if let Err(mpsc::SendError(Job::Save(_, done))) = service.tx.send(Job::Save(store, done)) {
        std::thread::spawn(move || done(Err("Tag writer unavailable".to_string())));
    }
}

pub fn refresh(cx: &mut App) -> gpui::Task<Result<(), String>> {
    check(cx, true)
}

// Metadata-only commands must see write failures but need no identity lookups.
pub(super) fn check(cx: &mut App, paths: bool) -> gpui::Task<Result<(), String>> {
    let (tx, rx) = oneshot::channel();
    let service = cx.global::<Service>();
    let generation = service.generation;
    let _ = service.tx.send(Job::Resolve(paths, tx));
    cx.spawn(async move |cx| {
        let changes = rx.await.map_err(|_| "Tag worker unavailable".to_string())??;
        let saved = cx.update(|cx| {
            if cx.global::<Service>().generation != generation {
                return Err("Tags changed during lookup. Read again.".to_string());
            }
            let Some(store) = changes else { return Ok(None) };
            let (tx, rx) = oneshot::channel();
            super::commit(cx, store, None, move |result| { let _ = tx.send(result); });
            Ok(Some(rx))
        })?;
        if let Some(saved) = saved { saved.await.map_err(|_| "Tag writer unavailable".to_string())??; }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct Fixture(PathBuf);

    impl Fixture {
        fn new(label: &str) -> Self {
            let path = std::env::temp_dir().join(format!("rf-db-{label}-{}-{}", std::process::id(),
                std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
    }

    #[test]
    fn smart_folders_keep_order_and_terms_after_reopen_and_delete() -> Result<()> {
        use rf_core::tags::{Join, SmartFolder};
        let dir = Fixture::new("smart");
        let mut db = Catalog::open(&dir.0)?;
        let mut store = db.store.clone();
        store.smart.push(SmartFolder { name: "A".into(), terms: vec![(Join::Or,1), (Join::And,2), (Join::Not,3)], favorites:true, days:Some(30) });
        store.smart.push(SmartFolder { name: "B".into(), terms: vec![], favorites:true, days:None });
        db.save(store.clone())?;
        store.rename(1, "new");
        db.save(store.clone())?;
        drop(db);
        let mut db = Catalog::open(&dir.0)?;
        assert_eq!(db.store.smart, store.smart);
        store.remove(2);
        db.save(store)?;
        drop(db);
        let db = Catalog::open(&dir.0)?;
        assert_eq!(db.store.smart.len(), 1);
        assert_eq!(db.store.smart[0].name, "B");
        Ok(())
    }

    #[test]
    fn backups_are_daily_rotate_seven_and_keep_unrelated_files() -> Result<()> {
        let dir = Fixture::new("backup");
        let root = dir.0.join("tag-backups");
        fs::create_dir(&root)?;
        fs::write(root.join("tags-manual.sqlite3"), b"keep")?;
        let db = Catalog::open(&dir.0)?;
        for day in 1..=9 {
            let date = chrono::NaiveDate::from_ymd_opt(2026,12,day).unwrap();
            backup(&db.db, &dir.0, date)?;
            backup(&db.db, &dir.0, date)?;
        }
        assert_eq!(fs::read_dir(&root)?.count(), 8);
        assert!(!root.join("tags-2026-12-02.sqlite3").exists());
        assert_eq!(fs::read(root.join("tags-manual.sqlite3"))?, b"keep");
        let copy = Connection::open_with_flags(root.join("tags-2026-12-03.sqlite3"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        assert_eq!(copy.query_row("SELECT count(*) FROM tags", [], |r| r.get::<_, i64>(0))?, db.store.defs.len() as i64);
        Ok(())
    }

    #[test]
    fn upgrading_v2_and_starring_keeps_identity_and_tag_order() -> Result<()> {
        let dir = Fixture::new("favorites");
        let db = Connection::open(dir.0.join("tags.sqlite3"))?;
        db.execute_batch(SCHEMA)?;
        db.execute_batch(FOLDERS)?;
        db.execute_batch("INSERT INTO tags VALUES(1,'first',1,NULL,0),(2,'other',2,NULL,1);
                          UPDATE catalog SET next_id=3;")?;
        let file = dir.0.join("offline.txt");
        db.execute("INSERT INTO items VALUES(?1,?2,17,42)", params![norm(&file), file.to_str()])?;
        db.execute("INSERT INTO assignments VALUES(?1,2,0),(?1,1,1)", [norm(&file)])?;
        drop(db);
        for favorite in [true, false] {
            let mut db = Catalog::open(&dir.0)?;
            assert_eq!(db.store.is_favorite(&file), !favorite);
            let mut edit = db.store.clone();
            edit.set_favorite(std::slice::from_ref(&file), favorite);
            db.save(edit)?;
        }
        let db = Catalog::open(&dir.0)?;
        assert!(!db.store.is_favorite(&file));
        assert_eq!(db.store.tags_of(&file), [2, 1]);
        assert_eq!(db.ids[&norm(&file)].index, 42);
        Ok(())
    }

    #[test]
    fn folder_links_upgrade_v1_and_survive_edits_without_changing_assignments() -> Result<()> {
        let dir = Fixture::new("folders");
        let db = Connection::open(dir.0.join("tags.sqlite3"))?;
        db.execute_batch(SCHEMA)?;
        db.execute_batch("INSERT INTO tags VALUES(1,'group',1,NULL,0),(2,'child',2,1,1);
                          UPDATE catalog SET next_id=3, revision=4;")?;
        let file = dir.0.join("old.txt");
        db.execute("INSERT INTO items VALUES(?1,?2,NULL,NULL)", params![norm(&file), file.to_str()])?;
        db.execute("INSERT INTO assignments VALUES(?1,2,0)", [norm(&file)])?;
        drop(db);
        let mut db = Catalog::open(&dir.0)?;
        assert_eq!(db.revision, 4);
        let mut edit = db.store.clone();
        let a = dir.0.join("旅行");
        let b = dir.0.join("second");
        assert!(edit.link_folder(1, a.clone()) && edit.link_folder(1, b.clone()));
        db.save(edit)?;
        drop(db);
        let mut db = Catalog::open(&dir.0)?;
        assert_eq!(db.store.folders(1), &[a.clone(), b.clone()]);
        assert_eq!(db.store.parent(2), Some(1));
        assert_eq!(db.store.tags_of(&file), &[2]);
        let mut edit = db.store.clone();
        edit.unlink_folder(1, &a);
        db.save(edit)?;
        drop(db);
        let db = Catalog::open(&dir.0)?;
        assert_eq!(db.store.folders(1), &[b]);
        assert_eq!(db.store.tags_of(&file), &[2]);
        Ok(())
    }

    #[test]
    fn one_time_import_preserves_order_parents_and_unicode_even_after_clear() -> Result<()> {
        let dir = Fixture::new("import");
        let json = dir.0.join("tags.json");
        let file = dir.0.join("春 01.png");
        fs::write(&file, "test")?;
        let mut old = TagStore::default();
        let parent = old.add("旅行", 0x1266cc);
        let child = old.add("春", 0xfa4405);
        assert!(old.set_parent(child, Some(parent)));
        old.assign(std::slice::from_ref(&file), child);
        old.assign(std::slice::from_ref(&file), parent);
        old.save(&json)?;
        let source = fs::read(&json)?;
        let mut db = Catalog::open(&dir.0)?;
        assert_eq!(db.store.defs, old.defs);
        assert_eq!(db.store.parent(child), Some(parent));
        assert_eq!(db.store.next_id, old.next_id);
        assert_eq!(db.store.items, old.items);
        let mut edit = db.store.clone();
        edit.remove(child);
        db.save(edit)?;
        assert_eq!(db.store.tags_of(&file), &[parent]);
        let mut clear = db.store.clone();
        for d in &db.store.defs { clear.remove(d.id); }
        db.save(clear)?;
        drop(db);
        let db = Catalog::open(&dir.0)?;
        assert!(db.store.items.is_empty() && db.store.defs.is_empty());
        assert_eq!(fs::read(json)?, source);
        Ok(())
    }

    #[test]
    fn failed_migration_and_stale_writer_do_not_overwrite_tags() -> Result<()> {
        let dir = Fixture::new("stale");
        let json = dir.0.join("tags.json");
        fs::write(&json, "{")?;
        assert!(Catalog::open(&dir.0).is_err());
        assert_eq!(fs::read_to_string(&json)?, "{");
        fs::write(json, r#"{"defs":[],"next_id":1}"#)?;
        let mut one = Catalog::open(&dir.0)?;
        let mut other = Catalog::open(&dir.0)?;
        let mut edit = one.store.clone();
        edit.add("new", 123);
        one.save(edit)?;
        assert!(other.save(TagStore::default()).is_err());
        let mut broken = one.store.clone();
        broken.defs.push(broken.defs[0].clone());
        assert!(one.save(broken).is_err());
        assert_eq!(Catalog::open(&dir.0)?.store.defs, one.store.defs);
        Ok(())
    }

    #[test]
    fn external_moves_reuse_and_swaps_follow_objects_across_restarts() -> Result<()> {
        let dir = Fixture::new("moves");
        let from = dir.0.join("before");
        let to = dir.0.join("after");
        fs::create_dir(&from)?;
        let a = from.join("a.txt");
        let b = from.join("b.txt");
        fs::write(&a, "original")?;
        fs::write(&b, "second")?;
        let mut db = Catalog::open(&dir.0)?;
        let mut edit = db.store.clone();
        edit.assign(std::slice::from_ref(&from), 1);
        edit.assign(std::slice::from_ref(&a), 2);
        edit.assign(std::slice::from_ref(&b), 3);
        db.save(edit)?;
        assert_eq!(db.ids.len(), 3, "this test requires a local NTFS temp directory");
        drop(db);
        fs::rename(&from, &to)?;
        fs::create_dir(&from)?;
        fs::write(&a, "replacement")?;
        let mut db = Catalog::open(&dir.0)?;
        let moved = db.resolve().expect("offline move");
        assert_eq!(moved.tags_of(&to), &[1]);
        assert!(moved.tags_of(&a).is_empty());
        assert!(moved.tags_of(&from).is_empty());
        let x = to.join("a.txt");
        let y = to.join("b.txt");
        assert_eq!(moved.tags_of(&x), &[2]);
        assert_eq!(moved.tags_of(&y), &[3]);
        db.save(moved)?;
        let tmp = dir.0.join("temp");
        fs::rename(&x, &tmp)?;
        fs::rename(&y, &x)?;
        fs::rename(&tmp, &y)?;
        let swapped = db.resolve().expect("swapped names");
        assert_eq!(swapped.tags_of(&x), &[3]);
        assert_eq!(swapped.tags_of(&y), &[2]);
        db.save(swapped)?;
        fs::copy(&x, dir.0.join("copy"))?;
        assert!(db.resolve().is_none());
        fs::remove_file(&x)?;
        fs::write(&x, "different")?;
        let detached = db.resolve().expect("replacement");
        assert!(detached.tags_of(&x).is_empty());
        assert!(detached.tags_of(&dir.0.join("copy")).is_empty());
        db.save(detached)?;
        assert_eq!(Catalog::open(&dir.0)?.store.tags_of(&y), &[2]);
        Ok(())
    }
}
