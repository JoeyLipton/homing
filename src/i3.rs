//! Just enough of i3's IPC protocol to list windows and focus or move them.
//!
//! A message is the magic string "i3-ipc", a 32-bit payload length, a
//! 32-bit message type, then the payload (JSON in replies).

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::Value;

use crate::a11y::Rect;

const MAGIC: &[u8] = b"i3-ipc";
const RUN_COMMAND: u32 = 0;
const GET_WORKSPACES: u32 = 1;
const GET_TREE: u32 = 4;

/// A window as i3 sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    /// i3's container id, for commands.
    pub con_id: u64,
    /// The X window.
    pub xid: u32,
    pub title: String,
    pub class: String,
    pub workspace: String,
    pub workspace_num: i64,
    pub focused: bool,
    pub urgent: bool,
    /// On a workspace that's on screen right now.
    pub visible: bool,
    pub rect: Rect,
}

pub struct I3 {
    path: PathBuf,
}

impl I3 {
    /// Finds i3's socket from `$I3SOCK` or the `I3_SOCKET_PATH` root window
    /// property (passed in by the caller).
    pub fn find(root_prop: Option<String>) -> Option<I3> {
        let path = std::env::var_os("I3SOCK")
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .or_else(|| root_prop.map(PathBuf::from))?;
        Some(I3 { path })
    }

    fn request(&self, kind: u32, payload: &str) -> std::io::Result<Value> {
        let mut s = UnixStream::connect(&self.path)?;
        s.set_read_timeout(Some(Duration::from_secs(2)))?;
        s.set_write_timeout(Some(Duration::from_secs(2)))?;
        let mut msg = Vec::with_capacity(14 + payload.len());
        msg.extend_from_slice(MAGIC);
        msg.extend_from_slice(&(payload.len() as u32).to_ne_bytes());
        msg.extend_from_slice(&kind.to_ne_bytes());
        msg.extend_from_slice(payload.as_bytes());
        s.write_all(&msg)?;
        let mut head = [0u8; 14];
        s.read_exact(&mut head)?;
        if &head[..6] != MAGIC {
            return Err(std::io::Error::other("not an i3 reply"));
        }
        let len = u32::from_ne_bytes([head[6], head[7], head[8], head[9]]) as usize;
        if len > 64 << 20 {
            return Err(std::io::Error::other("i3 reply too large"));
        }
        let mut body = vec![0u8; len];
        s.read_exact(&mut body)?;
        serde_json::from_slice(&body).map_err(std::io::Error::other)
    }

    pub fn command(&self, cmd: &str) -> std::io::Result<()> {
        let v = self.request(RUN_COMMAND, cmd)?;
        let ok =
            v.as_array().is_some_and(|a| a.iter().all(|r| r["success"].as_bool() == Some(true)));
        if ok { Ok(()) } else { Err(std::io::Error::other(format!("i3 said no to `{cmd}`: {v}"))) }
    }

    /// Every window, in workspace order.
    pub fn windows(&self) -> std::io::Result<Vec<Window>> {
        let tree = self.request(GET_TREE, "")?;
        let workspaces = self.request(GET_WORKSPACES, "")?;
        let visible: Vec<String> = workspaces
            .as_array()
            .map(|a| {
                a.iter()
                    .filter(|w| w["visible"].as_bool() == Some(true))
                    .filter_map(|w| w["name"].as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        Ok(parse_tree(&tree, &visible))
    }

    /// The windows you can see right now, on every monitor, from the
    /// bottom of the stack to the top.
    pub fn showing(&self) -> std::io::Result<Vec<Shown>> {
        let tree = self.request(GET_TREE, "")?;
        let workspaces = self.request(GET_WORKSPACES, "")?;
        let visible: Vec<String> = workspaces
            .as_array()
            .map(|a| {
                a.iter()
                    .filter(|w| w["visible"].as_bool() == Some(true))
                    .filter_map(|w| w["name"].as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        Ok(on_screen(&tree, &visible))
    }

    /// The name of the focused workspace, for "bring this window here".
    pub fn focused_workspace(&self) -> Option<String> {
        let v = self.request(GET_WORKSPACES, "").ok()?;
        v.as_array()?.iter().find(|w| w["focused"].as_bool() == Some(true))?["name"]
            .as_str()
            .map(String::from)
    }
}

/// Windows in a GET_TREE reply. `visible` names the workspaces on screen.
pub fn parse_tree(tree: &Value, visible: &[String]) -> Vec<Window> {
    let mut out = Vec::new();
    walk(tree, None, visible, &mut out);
    out.sort_by_key(|w| (w.workspace_num < 0, w.workspace_num, w.workspace.clone()));
    out
}

fn walk(node: &Value, ws: Option<(&str, i64)>, visible: &[String], out: &mut Vec<Window>) {
    let ws = if node["type"].as_str() == Some("workspace") {
        let name = node["name"].as_str().unwrap_or_default();
        // The scratchpad lives on a hidden workspace; leave it out.
        if name == "__i3_scratch" {
            return;
        }
        Some((name, node["num"].as_i64().unwrap_or(-1)))
    } else {
        ws
    };
    if let (Some(xid), Some((ws_name, ws_num))) = (node["window"].as_u64(), ws) {
        let r = &node["rect"];
        let props = &node["window_properties"];
        out.push(Window {
            con_id: node["id"].as_u64().unwrap_or(0),
            xid: xid as u32,
            title: node["name"].as_str().unwrap_or_default().to_string(),
            class: props["class"].as_str().unwrap_or_default().to_string(),
            workspace: ws_name.to_string(),
            workspace_num: ws_num,
            focused: node["focused"].as_bool().unwrap_or(false),
            urgent: node["urgent"].as_bool().unwrap_or(false),
            visible: visible.iter().any(|v| v == ws_name),
            rect: Rect::new(
                r["x"].as_i64().unwrap_or(0) as i32,
                r["y"].as_i64().unwrap_or(0) as i32,
                r["width"].as_i64().unwrap_or(0) as i32,
                r["height"].as_i64().unwrap_or(0) as i32,
            ),
        });
    }
    for key in ["nodes", "floating_nodes"] {
        if let Some(kids) = node[key].as_array() {
            for k in kids {
                walk(k, ws, visible, out);
            }
        }
    }
}

/// A window that's on screen.
#[derive(Debug, Clone, PartialEq)]
pub struct Shown {
    /// The X window.
    pub xid: u32,
    /// Its whole frame, title bar and border included.
    pub rect: Rect,
}

/// The windows on screen in a GET_TREE reply, bottom of the stack first:
/// each visible workspace's tiled windows (only the front one of tabs and
/// stacks), then its floating windows, the most recently focused last. A
/// fullscreen window hides everything else on its workspace (or on every
/// workspace, for global fullscreen).
pub fn on_screen(tree: &Value, visible: &[String]) -> Vec<Shown> {
    let mut global = None;
    find_fullscreen(tree, 2, &mut global);
    if let Some(node) = global {
        let mut out = Vec::new();
        front_windows(node, &mut out);
        return out;
    }
    let mut workspaces = Vec::new();
    find_workspaces(tree, visible, &mut workspaces);
    let mut out = Vec::new();
    for ws in workspaces {
        let mut full = None;
        find_fullscreen(ws, 1, &mut full);
        if let Some(node) = full {
            front_windows(node, &mut out);
            continue;
        }
        for kid in ws["nodes"].as_array().into_iter().flatten() {
            front_windows(kid, &mut out);
        }
        // Floating windows: i3 raises a floating window when it gets focus,
        // so the focus order (most recent first) is the stacking order,
        // upside down.
        let focus: Vec<u64> = ws["focus"]
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_u64).collect())
            .unwrap_or_default();
        let mut floating: Vec<&Value> =
            ws["floating_nodes"].as_array().into_iter().flatten().collect();
        floating.sort_by_key(|f| {
            let rank = f["id"].as_u64().and_then(|id| focus.iter().position(|&x| x == id));
            std::cmp::Reverse(rank.unwrap_or(usize::MAX))
        });
        for f in floating {
            front_windows(f, &mut out);
        }
    }
    out
}

fn find_workspaces<'a>(node: &'a Value, visible: &[String], out: &mut Vec<&'a Value>) {
    if node["type"].as_str() == Some("workspace") {
        let name = node["name"].as_str().unwrap_or_default();
        if visible.iter().any(|v| v == name) {
            out.push(node);
        }
        return;
    }
    for kid in node["nodes"].as_array().into_iter().flatten() {
        find_workspaces(kid, visible, out);
    }
}

fn find_fullscreen<'a>(node: &'a Value, mode: u64, found: &mut Option<&'a Value>) {
    if found.is_some() {
        return;
    }
    if node["fullscreen_mode"].as_u64() == Some(mode) && node["type"].as_str() != Some("workspace")
    {
        *found = Some(node);
        return;
    }
    for key in ["nodes", "floating_nodes"] {
        for kid in node[key].as_array().into_iter().flatten() {
            find_fullscreen(kid, mode, found);
        }
    }
}

/// The windows you can see in a container: all children of a split, only
/// the front child of tabs and stacks.
fn front_windows(node: &Value, out: &mut Vec<Shown>) {
    if let Some(xid) = node["window"].as_u64() {
        let r = &node["rect"];
        out.push(Shown {
            xid: xid as u32,
            rect: Rect::new(
                r["x"].as_i64().unwrap_or(0) as i32,
                r["y"].as_i64().unwrap_or(0) as i32,
                r["width"].as_i64().unwrap_or(0) as i32,
                r["height"].as_i64().unwrap_or(0) as i32,
            ),
        });
        return;
    }
    let kids: Vec<&Value> = node["nodes"].as_array().into_iter().flatten().collect();
    if matches!(node["layout"].as_str(), Some("tabbed" | "stacked")) {
        let front = node["focus"].as_array().and_then(|f| f.first()).and_then(Value::as_u64);
        let pick = kids.iter().find(|k| k["id"].as_u64() == front).or(kids.first());
        if let Some(k) = pick {
            front_windows(k, out);
        }
    } else {
        for k in kids {
            front_windows(k, out);
        }
    }
}

/// Quotes a workspace name for an i3 command.
pub fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_windows_in_a_tree() {
        let tree: Value = serde_json::from_str(
            r#"{"type":"root","nodes":[{"type":"output","name":"eDP-1","nodes":[
                {"type":"con","nodes":[{"type":"workspace","name":"__i3_scratch","num":-1,"nodes":[
                    {"id":9,"window":99,"name":"hidden","rect":{"x":0,"y":0,"width":1,"height":1}}]}]},
                {"type":"con","nodes":[
                  {"type":"workspace","name":"2: web","num":2,"nodes":[
                    {"id":5,"window":50,"name":"Firefox","focused":true,
                     "window_properties":{"class":"firefox"},
                     "rect":{"x":0,"y":0,"width":800,"height":600}}],
                   "floating_nodes":[{"type":"floating_con","nodes":[
                    {"id":6,"window":60,"name":"Calc","window_properties":{"class":"Galculator"},
                     "rect":{"x":10,"y":10,"width":200,"height":300}}]}]},
                  {"type":"workspace","name":"1","num":1,"nodes":[
                    {"id":7,"window":70,"name":"term","urgent":true,"rect":{"x":0,"y":0,"width":5,"height":5}}]}
                ]}]}]}"#,
        )
        .unwrap();
        let ws = parse_tree(&tree, &["2: web".to_string()]);
        let titles: Vec<&str> = ws.iter().map(|w| w.title.as_str()).collect();
        assert_eq!(titles, ["term", "Firefox", "Calc"], "sorted by workspace, scratchpad left out");
        assert!(ws[1].focused && ws[1].visible);
        assert!(!ws[0].visible && ws[0].urgent);
        assert_eq!(ws[2].class, "Galculator");
        assert_eq!(ws[2].workspace, "2: web");
        assert_eq!(ws[1].con_id, 5);
    }

    fn win(id: u64, xid: u64, x: i64) -> String {
        format!(r#"{{"id":{id},"window":{xid},"rect":{{"x":{x},"y":0,"width":100,"height":100}}}}"#)
    }

    #[test]
    fn only_windows_on_screen() {
        // Workspace 1 (visible): a split with a terminal and a tabbed
        // container whose front tab is 32, plus two floating windows, 41
        // focused more recently than 40. Workspace 2 is hidden.
        let tree = format!(
            r#"{{"type":"root","nodes":[{{"type":"output","name":"eDP-1","nodes":[
              {{"type":"con","nodes":[
                {{"type":"workspace","name":"1","focus":[41,3,40],"nodes":[
                  {w1},
                  {{"id":3,"layout":"tabbed","focus":[32,31],"nodes":[{w31},{w32}]}}],
                 "floating_nodes":[{{"id":40,"nodes":[{w40}]}},{{"id":41,"nodes":[{w41}]}}]}},
                {{"type":"workspace","name":"2","nodes":[{w2}]}}]}}]}}]}}"#,
            w1 = win(1, 100, 0),
            w31 = win(31, 310, 100),
            w32 = win(32, 320, 100),
            w40 = win(400, 400, 50),
            w41 = win(410, 410, 60),
            w2 = win(2, 200, 0),
        );
        let tree: Value = serde_json::from_str(&tree).unwrap();
        let xids: Vec<u32> = on_screen(&tree, &["1".into()]).iter().map(|s| s.xid).collect();
        assert_eq!(xids, [100, 320, 400, 410]);
    }

    #[test]
    fn a_fullscreen_window_hides_the_rest_of_its_workspace() {
        let tree = format!(
            r#"{{"type":"root","nodes":[{{"type":"output","nodes":[{{"type":"con","nodes":[
                {{"type":"workspace","name":"1","nodes":[{w1},
                  {{"id":5,"window":500,"fullscreen_mode":1,"rect":{{"x":0,"y":0,"width":9,"height":9}}}}]}},
                {{"type":"workspace","name":"3","nodes":[{w3}]}}]}}]}}]}}"#,
            w1 = win(1, 100, 0),
            w3 = win(3, 300, 0),
        );
        let tree: Value = serde_json::from_str(&tree).unwrap();
        let xids: Vec<u32> =
            on_screen(&tree, &["1".into(), "3".into()]).iter().map(|s| s.xid).collect();
        assert_eq!(xids, [500, 300], "the other monitor's workspace still shows");
    }

    #[test]
    fn quoting() {
        assert_eq!(quote(r#"2: "web""#), r#""2: \"web\"""#);
    }
}
