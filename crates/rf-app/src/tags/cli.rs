//! Request/response interface for local tag clients. The running file manager owns
//! the tag store. A CLI invocation never edits the settings files itself.
use std::io::Read;
use std::path::PathBuf;
use std::time::Duration;

use gpui::{App, AppContext};
use rf_core::tags::{TagDrop, TagStore};
use rf_win::single_instance;
use serde::Deserialize;
use serde_json::{Value, json};

const LIMIT: usize = 60 * 1024;
const USAGE: &str = "rustyfiles --tags [--json [--apply]]\n\
Lists tags from the running copy. --json reads one UTF-8 object from stdin.\n\
Operations: list, files, get, create, edit, move, assign, unassign. Edits are dry runs unless --apply is present.";

#[derive(Deserialize, Debug)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    List { #[serde(default)] offset: usize, limit: Option<usize> },
    Files { id: u32, #[serde(default)] direct: bool, #[serde(default)] offset: usize, limit: Option<usize> },
    Get { paths: Vec<PathBuf> },
    Create { name: String, parent: Option<u32>, color: Option<String> },
    Edit { id: u32, name: Option<String>, color: Option<String> },
    Move { id: u32, target: Destination },
    Assign { id: u32, paths: Vec<PathBuf> },
    Unassign { id: u32, paths: Vec<PathBuf> },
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
    // Only the manager sees its desktop's mapped drives. Validate file
    // existence on its pipe worker after authenticating the caller.
    fn validate(&self, check_files: bool) -> Result<(), String> {
        let paths = match self {
            Self::Get { paths } | Self::Assign { paths, .. } | Self::Unassign { paths, .. } => paths,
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
        let result = match self {
            Self::List { offset, limit } => page(&t.tree(), *offset, *limit, |(d, depth, _)| {
                json!({"id":d.id, "name":d.name, "label":crate::i18n::td(&d.name), "color":format!("#{:06X}", d.color), "parent":t.parent(d.id), "depth":depth})
            })?,
            Self::Files { id, direct, offset, limit } => {
                tag(t, *id)?;
                let paths = if *direct { t.paths_with(*id) } else { t.paths_in_group(*id) };
                page(&paths, *offset, *limit, |p| json!({"path":p, "ids":t.tags_of(p)}))?
            }
            Self::Get { paths } => json!({"items":paths.iter().map(|p| json!({"path":p, "ids":t.tags_of(p)})).collect::<Vec<_>>()}),
            _ => {
                let mut changed = t.clone();
                let data = self.edit(&mut changed)?;
                let different = changed.defs != t.defs || changed.items != t.items
                    || changed.defs.iter().any(|d| changed.parent(d.id) != t.parent(d.id));
                return Ok((data, different.then_some(changed)));
            }
        };
        Ok((result, None))
    }

    fn edit(&self, t: &mut TagStore) -> Result<Value, String> {
        let id = match self {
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
    format!("{}-tags", single_instance::instance_name())
}

fn reply_channel(pid: u32) -> String {
    format!("{}-reply-{pid}", channel())
}

fn error(reason: impl ToString) -> String {
    json!({"ok":false,"error":reason.to_string()}).to_string()
}

fn respond(pid: u32, result: String) {
    let body = if result.len() > LIMIT { error("Response too large. Reduce limit or paths.") } else { result };
    // Only replies can be retried. Never repeat a mutation on a timeout.
    for _ in 0..10 {
        if single_instance::send_cli(&reply_channel(pid), &body) { break; }
        std::thread::sleep(Duration::from_millis(30));
    }
}

pub fn serve(cx: &mut App) {
    use futures::StreamExt;
    let (tx, mut rx) = futures::channel::mpsc::unbounded();
    single_instance::serve_cli(&channel(), move |pid, text| {
        let request = serde_json::from_str::<Request>(&text).map_err(|e| e.to_string())
            .and_then(|r| r.command.validate(true).map(|_| r));
        match request {
            Ok(r) => { let _ = tx.unbounded_send((pid, r)); }
            Err(e) => respond(pid, error(e)),
        }
    });
    cx.spawn(async move |cx| {
        while let Some((pid, request)) = rx.next().await {
            if let Err(e) = cx.update(super::db::refresh).await {
                cx.background_spawn(async move { respond(pid, error(e)) }).detach();
                continue;
            }
            let _ = cx.update(|cx| {
                let answer = request.command.query(&cx.global::<super::Tags>().0);
                let result = match answer {
                    Ok((data, changed)) => {
                        let out = json!({"ok":true, "changed":changed.is_some(), "applied":request.apply && changed.is_some(), "data":data}).to_string();
                        if request.apply && let Some(store) = changed {
                            super::update_then(cx, |t| *t = store, move |saved| {
                                respond(pid, match saved { Ok(()) => out, Err(e) => error(e) });
                            });
                            return;
                        }
                        out
                    }
                    Err(e) => error(e),
                };
                cx.background_spawn(async move { respond(pid, result) }).detach();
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
    let (tx, rx) = std::sync::mpsc::channel();
    single_instance::serve_cli(&reply_channel(std::process::id()), move |_, msg| { let _ = tx.send(msg); });
    if !single_instance::send_cli(&channel(), &text) {
        return Err("Start the matching RustyFiles instance first.".into());
    }
    rx.recv_timeout(Duration::from_secs(12)).map_err(|_| "No reply. Verify current tags before retrying.".into())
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
        let (data, next) = cmd.query(store)?;
        if let Some(t) = next { *store = t; }
        Ok(data)
    }

    #[test]
    fn dry_run_and_bad_edits_leave_tags_intact() {
        let mut store = TagStore::default();
        let tag = store.defs[0].clone();
        let cmd: Command = serde_json::from_value(json!({"op":"create","name":"観賞","parent":tag.id})).unwrap();
        assert!(cmd.query(&store).unwrap().1.is_some());
        assert!(store.defs.iter().all(|d| d.name != "観賞"));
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
