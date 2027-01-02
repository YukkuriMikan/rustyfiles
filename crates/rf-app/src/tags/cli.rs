//! Request/response interface for local tag clients. The running file manager owns
//! the tag store. A CLI invocation never edits the settings files itself.
use std::io::Read;
use std::path::PathBuf;
use std::sync::mpsc::Sender;

use gpui::{App, AppContext as _};
use rf_core::tags::{TagDrop, TagStore};
use rf_win::single_instance;
use serde::Deserialize;
use serde_json::{Value, json};

const LIMIT: usize = 60 * 1024;
const USAGE: &str = "rustyfiles --tags [--json [--apply]]\n\
Lists tags from the running copy. --json reads one UTF-8 object from stdin.\n\
The paths field accepts one absolute path string or an array of absolute paths.\n\
Read: list, files, get, favorites, maintenance. Edit: create, edit, move, assign, unassign, favorite, unfavorite, merge, delete, batch.\n\
Edits are dry runs unless --apply is present. Use merge with id and into. Delete requires an empty tag by default.";

#[derive(Deserialize, Debug)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    Maintenance { #[serde(default)] check_paths: bool, #[serde(default)] offset: usize, limit: Option<usize> },
    Batch { commands: Vec<Command> },
    List { #[serde(default)] offset: usize, limit: Option<usize> },
    Files { id: u32, #[serde(default)] direct: bool, #[serde(default)] offset: usize, limit: Option<usize> },
    Favorites { id: Option<u32>, #[serde(default)] direct: bool, #[serde(default)] offset: usize, limit: Option<usize> },
    Get { #[serde(deserialize_with = "one_or_many_paths")] paths: Vec<PathBuf> },
    Create { name: String, parent: Option<u32>, color: Option<String> },
    Edit { id: u32, name: Option<String>, color: Option<String> },
    Move { id: u32, target: Destination },
    Merge { id: u32, into: u32 },
    Delete { id: u32, #[serde(default)] allow_nonempty: bool },
    Favorite { #[serde(deserialize_with = "one_or_many_paths")] paths: Vec<PathBuf> },
    Unfavorite { #[serde(deserialize_with = "one_or_many_paths")] paths: Vec<PathBuf> },
    Assign { id: u32, #[serde(deserialize_with = "one_or_many_paths")] paths: Vec<PathBuf> },
    Unassign { id: u32, #[serde(deserialize_with = "one_or_many_paths")] paths: Vec<PathBuf> },
}

// PowerShell pipelines can unwrap a one-element array. Normalize on both
// sides of the pipe, before the same size and path checks as a batch.
fn one_or_many_paths<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Vec<PathBuf>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Paths { One(String), Many(Vec<PathBuf>) }
    Ok(match Paths::deserialize(input)? {
        Paths::One(path) => vec![path.into()],
        Paths::Many(paths) => paths,
    })
}

#[derive(Deserialize, Debug)]
#[serde(rename_all = "snake_case")]
enum Destination {
    Root,
    Before(u32),
    After(u32),
    Into(u32),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    command: Command,
    apply: bool,
}

fn color(text: &str) -> Result<u32, String> {
    let digits = text.strip_prefix('#').unwrap_or(text);
    if digits.len() != 6 || !digits.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err("Expected #RRGGBB".into());
    }
    u32::from_str_radix(digits, 16).map_err(|e| e.to_string())
}

fn name(text: &str) -> Result<&str, String> {
    if text.trim().is_empty() || text.len() > 512 || text.chars().any(char::is_control) {
        return Err("Invalid tag name".into());
    }
    Ok(text.trim())
}

fn tag(t: &TagStore, id: u32) -> Result<&rf_core::tags::TagDef, String> {
    t.def(id).ok_or_else(|| format!("Unknown tag {id}"))
}

fn page<T>(items: &[T], offset: usize, limit: Option<usize>, entry: impl Fn(&T) -> Value) -> Result<Value, String> {
    let limit = limit.unwrap_or(50);
    if !(1..=200).contains(&limit) { return Err("limit must be 1..200".into()); }
    let values: Vec<_> = items.iter().skip(offset).take(limit).map(entry).collect();
    let next = offset + values.len();
    Ok(json!({"items":values, "total":items.len(), "next":(next < items.len()).then_some(next)}))
}

impl Command {
    fn needs_refresh(&self) -> bool {
        match self {
            Self::List { .. } | Self::Create { .. } | Self::Edit { .. } | Self::Move { .. } | Self::Maintenance { .. } => false,
            Self::Batch { commands } => commands.iter().any(Self::needs_refresh),
            _ => true,
        }
    }

    // Only the manager sees its desktop's mapped drives. Validate file
    // existence on its pipe worker after authenticating the caller.
    fn validate(&self, check_files: bool) -> Result<(), String> {
        if let Self::Batch { commands } = self {
            if !(1..=200).contains(&commands.len()) { return Err("Supply 1..200 edits".into()); }
            let mut count = 0;
            for cmd in commands {
                match cmd {
                    Self::Batch { .. } | Self::List { .. } | Self::Files { .. } | Self::Get { .. }
                    | Self::Favorites { .. } | Self::Maintenance { .. } => return Err("Only non-nested edits in batch".into()),
                    Self::Favorite { paths } | Self::Unfavorite { paths } |
                    Self::Assign { paths, .. } | Self::Unassign { paths, .. } => count += paths.len(),
                    _ => {}
                }
                if count > 200 { return Err("Batch exceeds 200 paths".into()); }
                cmd.validate(check_files)?;
            }
            return Ok(());
        }
        let paths = match self {
            Self::Get { paths } | Self::Assign { paths, .. } | Self::Unassign { paths, .. }
            | Self::Favorite { paths } | Self::Unfavorite { paths } => paths,
            _ => return Ok(()),
        };
        if !(1..=200).contains(&paths.len()) { return Err("Supply 1..200 paths".into()); }
        for p in paths {
            if !p.is_absolute() || p.components().any(|c| c == std::path::Component::ParentDir)
                || p.to_string_lossy().chars().any(char::is_control)
            {
                return Err(format!("Expected an absolute path without '..': {}", p.display()));
            }
            if check_files && matches!(self, Self::Assign { .. }) {
                std::fs::metadata(p).map_err(|e| format!("{}: {e}", p.display()))?;
            }
        }
        Ok(())
    }

    fn query(&self, t: &TagStore) -> Result<(Value, Option<TagStore>), String> {
        let describe = |p: &PathBuf| json!({"path":p, "ids":t.tags_of(p), "favorite":t.is_favorite(p)});
        let result = match self {
            Self::List { offset, limit } => page(&t.tree(), *offset, *limit, |(d, depth, _)| {
                json!({"id":d.id, "name":d.name, "label":crate::i18n::td(&d.name), "color":format!("#{:06X}", d.color), "parent":t.parent(d.id), "depth":depth})
            })?,
            Self::Files { id, direct, offset, limit } => {
                tag(t, *id)?;
                let paths = if *direct { t.paths_with(*id) } else { t.paths_in_group(*id) };
                page(&paths, *offset, *limit, describe)?
            }
            Self::Favorites { id, direct, offset, limit } => {
                let group = if let Some(id) = *id {
                    tag(t, id)?;
                    Some(if *direct { std::collections::BTreeSet::from([id]) } else { t.group_ids(id) })
                } else {
                    if *direct { return Err("direct requires a tag id".into()); }
                    None
                };
                let items: Vec<_> = t.items.values().filter(|f| f.favorite &&
                    group.as_ref().is_none_or(|ids| f.tags.iter().any(|id| ids.contains(id)))).collect();
                page(&items, *offset, *limit, |f| json!({"path":f.path, "ids":f.tags, "favorite":true}))?
            }
            Self::Get { paths } => json!({"items":paths.iter().map(describe).collect::<Vec<_>>()}),
            _ => {
                let mut changed = t.clone();
                let data = self.edit(&mut changed)?;
                let different = changed != *t;
                return Ok((data, different.then_some(changed)));
            }
        };
        Ok((result, None))
    }

    fn edit(&self, t: &mut TagStore) -> Result<Value, String> {
        let id = match self {
            Self::Batch { commands } => {
                let mut results = Vec::with_capacity(commands.len());
                for (i, cmd) in commands.iter().enumerate() {
                    results.push(cmd.edit(t).map_err(|e| format!("commands[{i}]: {e}"))?);
                }
                return Ok(json!({"results":results}));
            }
            Self::Create { name: label, parent, color: rgb } => {
                let label = name(label)?;
                if let Some(p) = *parent { tag(t, p)?; }
                if let Some(existing) = t.defs.iter().find(|d| t.parent(d.id) == *parent && d.name == label) {
                    return Ok(json!({"id":existing.id, "existing":true}));
                }
                let rgb = rgb.as_deref().map(color).transpose()?.unwrap_or_else(|| t.suggested_color(None));
                let id = t.add(label, rgb);
                t.set_parent(id, *parent);
                id
            }
            Self::Edit { id, name: label, color: rgb } => {
                tag(t, *id)?;
                if label.is_none() && rgb.is_none() { return Err("Supply name or color".into()); }
                if let Some(text) = label { t.rename(*id, name(text)?); }
                if let Some(text) = rgb { t.recolor(*id, color(text)?); }
                *id
            }
            Self::Move { id, target } => {
                let to = match *target {
                    Destination::Root => TagDrop::Root,
                    Destination::Before(i) => TagDrop::Before(i),
                    Destination::After(i) => TagDrop::After(i),
                    Destination::Into(i) => TagDrop::Into(i),
                };
                if !t.move_tag(*id, to) { return Err("Unknown tag or cyclic move".into()); }
                *id
            }
            Self::Favorite { paths } | Self::Unfavorite { paths } => {
                let add = matches!(self, Self::Favorite { .. });
                let mut count = 0;
                for p in paths {
                    if t.tags_of(p).is_empty() { return Err(format!("Not tagged: {}", p.display())); }
                    if t.is_favorite(p) != add {
                        t.set_favorite(std::slice::from_ref(p), add);
                        count += 1;
                    }
                }
                return Ok(json!({"favorite":add, "affected":count}));
            }
            Self::Delete { id, allow_nonempty } => {
                let label = tag(t, *id)?.name.clone();
                let affected = t.items.values().filter(|item| item.tags.contains(id)).count();
                let children = t.defs.iter().filter(|d| t.parent(d.id) == Some(*id)).count();
                let folders = t.folders(*id).len();
                let smart = t.smart.iter().filter(|f| f.terms.iter().any(|term| term.1 == *id)).count();
                if !*allow_nonempty && (affected != 0 || children != 0 || folders != 0 || smart != 0) {
                    return Err(format!("Tag {id} has {affected} assignments, {children} children, {folders} folder links and {smart} smart folders. Merge it or explicitly set allow_nonempty."));
                }
                t.remove(*id);
                return Ok(json!({"id":id, "name":label, "affected":affected, "children":children, "folders":folders,"smart_folders":smart}));
            }
            Self::Merge { id, into } => {
                let label = tag(t, *id)?.name.clone();
                let target = tag(t, *into)?.name.clone();
                if t.group_ids(*id).contains(into) { return Err("Cannot merge a tag into itself or a descendant".into()); }
                let folders = t.folders(*id).len();
                let smart = t.smart.iter().filter(|f| f.terms.iter().any(|term| term.1 == *id)).count();
                let (affected, duplicates, children) = super::bulk::merge(t, *id, *into)?;
                return Ok(json!({"id":id, "name":label, "into":into, "target_name":target, "affected":affected,
                    "duplicates":duplicates, "children":children, "folders":folders, "smart_folders":smart}));
            }
            Self::Assign { id, paths } | Self::Unassign { id, paths } => {
                tag(t, *id)?;
                let add = matches!(self, Self::Assign { .. });
                let mut count = 0;
                for p in paths {
                    if t.has(p, *id) != add {
                        t.toggle(std::slice::from_ref(p), *id);
                        count += 1;
                    }
                }
                return Ok(json!({"id":id, "affected":count}));
            }
            _ => return Err("Expected a tag edit".into()),
        };
        let d = tag(t, id)?;
        Ok(json!({"id":id, "name":d.name, "parent":t.parent(id), "color":format!("#{:06X}", d.color)}))
    }
}

fn channel() -> String {
    // Never hand an edit to an older listener expecting a separate reply pipe.
    format!("{}-tags-v2", single_instance::instance_name())
}

fn error(reason: impl ToString) -> String {
    json!({"ok":false,"error":reason.to_string()}).to_string()
}

fn respond(reply: Sender<String>, result: String) {
    let body = if result.len() > LIMIT { error("Response too large. Reduce limit or paths.") } else { result };
    let _ = reply.send(body);
}

pub fn serve(cx: &mut App) {
    use futures::StreamExt;
    let (tx, mut rx) = futures::channel::mpsc::unbounded();
    single_instance::serve_cli(&channel(), move |reply, text| {
        let request = serde_json::from_str::<Request>(&text).map_err(|e| e.to_string())
            .and_then(|r| r.command.validate(true).map(|_| r));
        match request {
            Ok(r) => { let _ = tx.unbounded_send((reply, r)); }
            Err(e) => respond(reply, error(e)),
        }
    });
    cx.spawn(async move |cx| {
        while let Some((reply, request)) = rx.next().await {
            if let Err(e) = cx.update(|cx| super::db::check(cx, request.command.needs_refresh())).await {
                respond(reply, error(e));
                continue;
            }
            if let Command::Maintenance { check_paths, offset, limit } = &request.command {
                let (paths, offset, limit) = (*check_paths, *offset, *limit);
                let snapshot = cx.update(|cx| cx.global::<super::Tags>().0.clone());
                cx.background_spawn(async move {
                    let rows = super::maintenance::report(&snapshot, paths);
                    respond(reply, match page(&rows, offset, limit, Value::clone) {
                        Ok(data) => json!({"ok":true,"changed":false,"applied":false,"data":data}).to_string(),
                        Err(e) => error(e),
                    });
                }).detach();
                continue;
            }
            // A batch may touch thousands of assignments. Only publication
            // belongs on the window thread, and only if the plan is still fresh.
            let snapshot = cx.update(|cx| cx.global::<super::Tags>().0.clone());
            let apply = request.apply;
            let (snapshot, answer) = cx.background_spawn(async move {
                let answer = request.command.query(&snapshot);
                (snapshot, answer)
            }).await;
            cx.update(|cx| {
                if !std::sync::Arc::ptr_eq(&snapshot, &cx.global::<super::Tags>().0) {
                    respond(reply, error("Tags changed during lookup. Read again."));
                    return;
                }
                let result = match answer {
                    Ok((data, changed)) => {
                        let out = json!({"ok":true, "changed":changed.is_some(), "applied":apply && changed.is_some(), "data":data}).to_string();
                        if out.len() > LIMIT {
                            respond(reply, error("Response too large. Reduce limit, commands or paths."));
                            return;
                        }
                        if apply && let Some(store) = changed {
                            super::commit(cx, store, Some("--tags"), move |saved| {
                                respond(reply, match saved { Ok(()) => out, Err(e) => error(e) });
                            });
                            return;
                        }
                        out
                    }
                    Err(e) => error(e),
                };
                respond(reply, result);
            });
        }
    }).detach();
}

fn client(args: &[String]) -> Result<String, String> {
    let apply = args == ["--json", "--apply"];
    let command = if args.is_empty() {
        json!({"op":"list"})
    } else if apply || args == ["--json"] {
        let mut buf = String::new();
        std::io::stdin().take(LIMIT as u64 + 1).read_to_string(&mut buf).map_err(|e| e.to_string())?;
        if buf.len() > LIMIT { return Err("Request exceeds 60 KiB".into()); }
        serde_json::from_str(buf.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?
    } else {
        return Err(USAGE.into());
    };
    let text = json!({"command":command, "apply":apply}).to_string();
    if text.len() > LIMIT { return Err("Request exceeds 60 KiB".into()); }
    let req: Request = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    req.command.validate(false)?;
    single_instance::request_cli(&channel(), &text)
}

pub fn main() -> i32 {
    let args: Vec<_> = std::env::args().skip(2).collect();
    if args == ["--help"] {
        crate::state_api::write_out(USAGE);
        return 0;
    }
    let text = client(&args).unwrap_or_else(error);
    crate::state_api::write_out(&text);
    if serde_json::from_str::<Value>(&text).is_ok_and(|v| v["ok"] == true) { 0 } else { 1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(store: &mut TagStore, input: Value) -> Result<Value, String> {
        let cmd: Command = serde_json::from_value(input).map_err(|e| e.to_string())?;
        cmd.validate(false)?;
        let (data, next) = cmd.query(store)?;
        if let Some(t) = next { *store = t; }
        Ok(data)
    }

    #[test]
    fn batch_is_one_edit_and_invalid_commands_do_not_publish_partial_changes() {
        let mut t = TagStore::default();
        let p = r"C:\one.jpg";
        let assign = json!({"op":"assign","id":1,"paths":p});
        for invalid in [json!({"op":"list"}), json!({"op":"batch","commands":[assign]}),
            json!({"op":"delete","id":1})] {
            assert!(run(&mut t, json!({"op":"batch","commands":[assign,invalid]})).is_err());
            assert!(t.items.is_empty());
        }
        let ok = json!({"op":"batch","commands":[assign,{"op":"favorite","paths":p}]});
        let plan: Command = serde_json::from_value(ok.clone()).unwrap();
        assert!(plan.query(&t).unwrap().1.is_some());
        assert!(t.items.is_empty());
        assert_eq!(run(&mut t,ok).unwrap()["results"][1]["affected"],1);
        assert!(t.is_favorite(p.as_ref()));
    }

    #[test]
    fn queries_guard_deletion_and_follow_merges() {
        use rf_core::tags::{Join, SmartFolder};
        let mut t = TagStore::default();
        t.smart.push(SmartFolder { name:"test".into(), terms:vec![(Join::Or,1)], favorites:false, days:None });
        assert!(run(&mut t,json!({"op":"delete","id":1})).is_err());
        run(&mut t,json!({"op":"merge","id":1,"into":2})).unwrap();
        assert_eq!(t.smart[0].terms,[(Join::Or,2)]);
        let result = run(&mut t,json!({"op":"delete","id":2,"allow_nonempty":true})).unwrap();
        assert_eq!(result["smart_folders"],1);
        assert!(t.smart.is_empty());
    }

    #[test]
    fn favorites_are_shared_paginated_idempotent_and_atomic() {
        let mut t = TagStore::default();
        let (a, b) = (r"C:\a.txt", r"C:\b.txt");
        t.set_parent(2, Some(1));
        t.assign(&[a.into(), b.into()], 2);
        let star = json!({"op":"favorite","paths":[a,b,a]});
        let cmd: Command = serde_json::from_value(star.clone()).unwrap();
        assert!(cmd.query(&t).unwrap().1.is_some());
        assert!(!t.is_favorite(a.as_ref()));
        assert_eq!(run(&mut t, star.clone()).unwrap()["affected"], 2);
        assert_eq!(run(&mut t, star).unwrap()["affected"], 0);
        let first = run(&mut t, json!({"op":"favorites","id":1,"limit":1})).unwrap();
        assert_eq!(first["next"], 1);
        assert_eq!(first["total"], 2);
        assert_eq!(run(&mut t, json!({"op":"favorites","id":1,"direct":true})).unwrap()["total"], 0);
        assert_eq!(run(&mut t, json!({"op":"files","id":2})).unwrap()["items"][0]["favorite"], true);
        assert!(run(&mut t, json!({"op":"unfavorite","paths":[a,r"C:\missing"]})).is_err());
        assert_eq!(run(&mut t, json!({"op":"get","paths":a})).unwrap()["items"][0]["favorite"], true);
        assert_eq!(run(&mut t, json!({"op":"unfavorite","paths":a})).unwrap()["affected"], 1);
        assert_eq!(run(&mut t, json!({"op":"favorites"})).unwrap()["total"], 1);
        assert_eq!(t.tags_of(a.as_ref()), [2]);
    }

    #[test]
    fn merge_keeps_children_stars_and_tag_order_and_delete_is_empty_by_default() {
        let mut t = TagStore::default();
        let (a, b) = (r"C:\a.txt", r"C:\b.txt");
        t.set_parent(3, Some(1));
        t.assign(&[a.into(), b.into()], 1);
        t.assign(&[b.into()], 2);
        t.set_favorite(&[a.into()], true);
        for cmd in [json!({"op":"merge","id":1,"into":1}), json!({"op":"merge","id":1,"into":3}),
            json!({"op":"delete","id":1}), json!({"op":"delete","id":999})] {
            assert!(run(&mut t, cmd).is_err());
        }
        let merge = json!({"op":"merge","id":1,"into":2});
        let plan: Command = serde_json::from_value(merge.clone()).unwrap();
        assert_eq!(plan.query(&t).unwrap().0["duplicates"], 1);
        assert_eq!(t.tags_of(b.as_ref()), [1, 2]);
        assert_eq!(run(&mut t, merge).unwrap()["affected"], 2);
        assert_eq!(t.parent(3), Some(2));
        assert!(t.def(1).is_none() && t.is_favorite(a.as_ref()));
        assert_eq!(t.tags_of(a.as_ref()), [2]);
        assert_eq!(t.tags_of(b.as_ref()), [2]);
        assert_eq!(run(&mut t, json!({"op":"delete","id":3})).unwrap()["affected"], 0);
        assert!(t.def(3).is_none());
        assert_eq!(run(&mut t, json!({"op":"delete","id":2,"allow_nonempty":true})).unwrap()["affected"], 2);
        assert!(t.items.is_empty());
    }

    #[test]
    fn single_path_and_one_element_array_have_the_same_contract() {
        let file = r"C:\写真 1.png";
        for paths in [json!(file), json!([file])] {
            let mut store = TagStore::default();
            let id = store.defs[0].id;
            let assign = json!({"op":"assign","id":id,"paths":paths});
            let req: Request = serde_json::from_value(json!({"command":assign,"apply":false})).unwrap();
            req.command.validate(false).unwrap();
            assert_eq!(run(&mut store, assign).unwrap()["affected"], 1);
            let get = json!({"op":"get","paths":paths});
            assert_eq!(run(&mut store, get.clone()).unwrap()["items"], json!([{"path":file,"ids":[id],"favorite":false}]));
            assert_eq!(run(&mut store, json!({"op":"unassign","id":id,"paths":paths})).unwrap()["affected"], 1);
            assert_eq!(run(&mut store, get).unwrap()["items"][0]["ids"], json!([]));
        }
        for paths in [json!(null), json!(1), json!({}), json!([null]), json!([]), json!(""), json!("relative"), json!(r"C:\x\..\y"), json!(vec![file; 201])] {
            let get = serde_json::from_value::<Command>(json!({"op":"get","paths":paths}));
            assert!(get.is_err() || get.unwrap().validate(false).is_err());
        }
    }

    #[test]
    fn dry_run_and_bad_edits_leave_tags_intact() {
        let mut store = TagStore::default();
        let tag = store.defs[0].clone();
        let cmd: Command = serde_json::from_value(json!({"op":"create","name":"観賞","parent":tag.id})).unwrap();
        assert!(cmd.query(&store).unwrap().1.is_some());
        assert!(store.defs.iter().all(|d| d.name != "観賞"));
        // Delete is supported now, but still refuses a tag in use.
        store.assign(&[r"C:\one.txt".into()], tag.id);
        for bad in [
            json!({"op":"edit","id":tag.id,"name":"different","color":"#FF"}),
            json!({"op":"move","id":tag.id,"target":{"into":tag.id}}),
            json!({"op":"delete","id":tag.id}),
            json!({"op":"create","name":"oops","parent":9999}),
            json!({"op":"create","name":"oops","parnet":tag.id}),
            json!({"op":"list","limit":0}),
        ] {
            assert!(run(&mut store, bad).is_err());
            assert_eq!(store.def(tag.id), Some(&tag));
        }
        assert!(Command::Get { paths: vec!["relative.txt".into()] }.validate(true).is_err());
        assert!(Command::Assign { id: tag.id, paths: vec![] }.validate(true).is_err());
    }

    #[test]
    fn repeated_batch_changes_keep_unrelated_labels() {
        let mut store = TagStore::default();
        let parent = store.add("写真", 0);
        let create = json!({"op":"create","name":"旅行","color":"#00aabb","parent":parent});
        let child = run(&mut store, create.clone()).unwrap()["id"].as_u64().unwrap() as u32;
        assert_eq!(run(&mut store, create).unwrap()["id"], child);
        let p = r"C:\写真 1.png";
        let q = r"C:\写真 2.png";
        store.assign(&[p.into()], parent);
        let assign = json!({"op":"assign","id":child,"paths":[p,p,q]});
        assert_eq!(run(&mut store, assign.clone()).unwrap()["affected"], 2);
        assert_eq!(run(&mut store, assign).unwrap()["affected"], 0);
        let page = run(&mut store, json!({"op":"files","id":parent,"limit":1})).unwrap();
        assert_eq!(page["next"], 1);
        assert_eq!(page["total"], 2);
        assert_eq!(run(&mut store, json!({"op":"files","id":parent,"direct":true})).unwrap()["total"], 1);
        let remove = json!({"op":"unassign","id":child,"paths":[p,q,p]});
        assert_eq!(run(&mut store, remove.clone()).unwrap()["affected"], 2);
        assert_eq!(run(&mut store, remove).unwrap()["affected"], 0);
        assert_eq!(store.tags_of(p.as_ref()), &[parent]);
    }
}
