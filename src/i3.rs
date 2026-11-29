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

    #[test]
    fn quoting() {
        assert_eq!(quote(r#"2: "web""#), r#""2: \"web\"""#);
    }
}
