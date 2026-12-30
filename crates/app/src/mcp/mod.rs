//! Model Context Protocol server: `stepper --mcp` lets AI agents open,
//! inspect and render CAD files with Stepper's own loaders and renderer,
//! without a window. It speaks JSON-RPC 2.0 over stdio, one message per
//! line; stdout carries only protocol messages, diagnostics go to stderr.
//!
//! Both protocol eras are served. Clients up to revision 2025-11-25 open
//! with `initialize`; 2026-07-28 clients call `server/discover` and carry
//! the protocol version in every request's `_meta`. Only tools are offered
//! (see `tools`), so nothing else differs between the two.

pub mod install;
pub mod json;
mod tools;

use json::{J, echo, obj};
use std::io::{BufRead, Write};
use stepper_gltf::json::Value;

/// Revisions with per-request `_meta` (no handshake).
const MODERN: &[&str] = &["2026-07-28"];
/// Revisions that open with `initialize`, newest first.
const LEGACY: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";

const INSTRUCTIONS: &str = "Stepper opens STEP (.step, .stp), Parasolid (.x_t), DXF (.dxf), binary glTF (.glb), STL (.stl) and Blender (.blend) files. \
Call inspect first for the assembly tree, node ids and sizes; render to look at the model (several views in one call with views; \
isolate parts with show_only, find one with highlight and frame); pick to name the part at a pixel of a render. \
Units are millimetres, Z up. Loaded files stay in memory, so repeat calls on a file are fast.";

/// Serve until stdin closes. Returns the process exit code.
pub fn run() -> i32 {
    let mut server = Server {
        tools: tools::Tools::new(),
        legacy: false,
    };
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let mut line = Vec::new();
    loop {
        line.clear();
        match input.read_until(b'\n', &mut line) {
            Ok(0) => return 0,
            Ok(_) => {}
            Err(e) => {
                eprintln!("stepper mcp: reading stdin: {e}");
                return 1;
            }
        }
        let text = String::from_utf8_lossy(&line);
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        if let Some(reply) = server.handle(text) {
            let mut out = std::io::stdout().lock();
            if writeln!(out, "{reply}").and_then(|_| out.flush()).is_err() {
                return 0;
            }
        }
    }
}

struct Server {
    tools: tools::Tools,
    /// A client opened with `initialize`: requests without `_meta` follow
    /// that legacy session.
    legacy: bool,
}

/// A JSON-RPC error: code and message, with optional data.
type RpcError = (i64, String, Option<J>);

fn server_info() -> J {
    obj([
        ("name", "stepper".into()),
        ("title", "Stepper".into()),
        ("version", env!("CARGO_PKG_VERSION").into()),
    ])
}

fn error(id: J, (code, message, data): RpcError) -> J {
    let mut e = obj([("code", J::Int(code)), ("message", message.into())]);
    if let Some(d) = data {
        e = e.with("data", d);
    }
    obj([("jsonrpc", "2.0".into()), ("id", id), ("error", e)])
}

impl Server {
    /// One line in, at most one line out.
    fn handle(&mut self, text: &str) -> Option<String> {
        let v = match stepper_gltf::json::parse(text) {
            Ok(v) => v,
            Err(e) => {
                let e = e.trim_start_matches("glTF JSON: ");
                return Some(error(J::Null, (-32700, format!("parse error: {e}"), None)).to_string());
            }
        };
        match &v {
            // A batch (revision 2025-03-26 allowed them).
            Value::Arr(items) if items.is_empty() => {
                Some(error(J::Null, (-32600, "invalid request: empty batch".into(), None)).to_string())
            }
            Value::Arr(items) => {
                let replies: Vec<J> = items.iter().filter_map(|m| self.message(m)).collect();
                (!replies.is_empty()).then(|| J::Arr(replies).to_string())
            }
            _ => self.message(&v).map(|j| j.to_string()),
        }
    }

    fn message(&mut self, v: &Value) -> Option<J> {
        let id = v.get("id");
        let Some(method) = v.get("method").as_str() else {
            // A response (this server sends no requests) needs no answer.
            let response = !v.get("result").is_null() || !v.get("error").is_null();
            return (!response).then(|| {
                error(
                    echo(id),
                    (-32600, "invalid request: no method".into(), None),
                )
            });
        };
        // Notifications (initialized, cancelled, ...) need nothing from us.
        if id.is_null() {
            return None;
        }
        let params = v.get("params");
        let version = params.get("_meta").get(VERSION_KEY).as_str();
        let reply = match self.check_version(&method, version.as_deref()) {
            Err(e) => Err(e),
            Ok(()) => self.dispatch(&method, params, version.is_some()),
        };
        Some(match reply {
            Ok(mut result) => {
                if version.is_some() {
                    result = result
                        .with("resultType", "complete".into())
                        .with(
                            "_meta",
                            obj([("io.modelcontextprotocol/serverInfo", server_info())]),
                        );
                }
                obj([
                    ("jsonrpc", "2.0".into()),
                    ("id", echo(id)),
                    ("result", result),
                ])
            }
            Err(e) => error(echo(id), e),
        })
    }

    fn check_version(&self, method: &str, version: Option<&str>) -> Result<(), RpcError> {
        let all = || J::Arr(MODERN.iter().chain(LEGACY).map(|&v| v.into()).collect());
        match version {
            Some(v) if MODERN.contains(&v) || LEGACY.contains(&v) => Ok(()),
            Some(v) => Err((
                -32022,
                "Unsupported protocol version".into(),
                Some(obj([("supported", all()), ("requested", v.into())])),
            )),
            // No version: fine in a legacy session, or to open one.
            None if self.legacy || method == "initialize" || method == "ping" => Ok(()),
            None => Err((
                -32602,
                format!(
                    "Invalid params: _meta[\"{VERSION_KEY}\"] is required (or open a session with initialize)"
                ),
                None,
            )),
        }
    }

    fn dispatch(&mut self, method: &str, params: &Value, modern: bool) -> Result<J, RpcError> {
        let tools_cap = || obj([("tools", obj([]))]);
        match method {
            "initialize" => {
                self.legacy = true;
                let asked = params.get("protocolVersion").as_str();
                let version = asked
                    .as_deref()
                    .filter(|v| LEGACY.contains(v))
                    .unwrap_or(LEGACY[0]);
                Ok(obj([
                    ("protocolVersion", version.into()),
                    ("capabilities", tools_cap()),
                    ("serverInfo", server_info()),
                    ("instructions", INSTRUCTIONS.into()),
                ]))
            }
            "ping" => Ok(obj([])),
            "server/discover" => Ok(obj([
                (
                    "supportedVersions",
                    J::Arr(MODERN.iter().chain(LEGACY).map(|&v| v.into()).collect()),
                ),
                ("capabilities", tools_cap()),
                ("instructions", INSTRUCTIONS.into()),
                ("ttlMs", J::Int(86_400_000)),
                ("cacheScope", "public".into()),
            ])),
            "tools/list" => {
                let mut r = obj([("tools", J::Raw(tools::list()))]);
                if modern {
                    r = r
                        .with("ttlMs", J::Int(86_400_000))
                        .with("cacheScope", "public".into());
                }
                Ok(r)
            }
            "tools/call" => {
                let Some(name) = params.get("name").as_str() else {
                    return Err((-32602, "Invalid params: name is required".into(), None));
                };
                let args = params.get("arguments");
                let tools = &mut self.tools;
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    tools.call(&name, args)
                }));
                let result = match outcome {
                    Ok(None) => {
                        return Err((-32602, format!("Unknown tool: {name}"), None));
                    }
                    Ok(Some(r)) => r,
                    Err(p) => {
                        // The GPU may be in any state after a panic: start it afresh.
                        self.tools.reset_gpu();
                        let what = p
                            .downcast_ref::<String>()
                            .map(String::as_str)
                            .or_else(|| p.downcast_ref::<&str>().copied())
                            .unwrap_or("panic");
                        Err(format!("internal error: {what}"))
                    }
                };
                Ok(match result {
                    Ok(content) => obj([
                        ("content", J::Arr(content.into_iter().map(tools::Content::json).collect())),
                        ("isError", false.into()),
                    ]),
                    Err(msg) => obj([
                        ("content", J::Arr(vec![tools::Content::Text(msg).json()])),
                        ("isError", true.into()),
                    ]),
                })
            }
            _ => Err((-32601, format!("Method not found: {method}"), None)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stepper_gltf::json::parse;

    fn server() -> Server {
        Server {
            tools: tools::Tools::new(),
            legacy: false,
        }
    }

    fn ask(s: &mut Server, msg: &str) -> String {
        s.handle(msg).expect("a reply")
    }

    #[test]
    fn legacy_handshake_and_listing() {
        let mut s = server();
        let r = ask(
            &mut s,
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#,
        );
        let v = parse(&r).unwrap();
        assert_eq!(v.get("id").as_index(), Some(1));
        assert_eq!(v.get("result").get("protocolVersion").as_str().unwrap(), "2025-06-18");
        assert_eq!(v.get("result").get("serverInfo").get("name").as_str().unwrap(), "stepper");
        assert!(matches!(v.get("result").get("capabilities").get("tools"), Value::Obj(_)));
        assert!(s.handle(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).is_none());
        let r = ask(&mut s, r#"{"jsonrpc":"2.0","id":"x","method":"tools/list"}"#);
        let v = parse(&r).unwrap();
        assert_eq!(v.get("id").as_str().unwrap(), "x");
        let names: Vec<String> = v
            .get("result")
            .get("tools")
            .as_array()
            .iter()
            .map(|t| t.get("name").as_str().unwrap().into_owned())
            .collect();
        assert_eq!(names, ["inspect", "render", "pick"]);
        assert!(v.get("result").get("resultType").is_null());
    }

    #[test]
    fn unknown_legacy_version_gets_the_newest_legacy_one() {
        let mut s = server();
        let r = ask(
            &mut s,
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2099-01-01"}}"#,
        );
        let v = parse(&r).unwrap();
        assert_eq!(v.get("result").get("protocolVersion").as_str().unwrap(), LEGACY[0]);
    }

    #[test]
    fn modern_requests_carry_their_version() {
        let mut s = server();
        let meta = r#""_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}"#;
        let r = ask(
            &mut s,
            &format!(r#"{{"jsonrpc":"2.0","id":1,"method":"server/discover","params":{{{meta}}}}}"#),
        );
        let v = parse(&r).unwrap();
        let res = v.get("result");
        assert_eq!(res.get("resultType").as_str().unwrap(), "complete");
        assert_eq!(res.get("supportedVersions").as_array()[0].as_str().unwrap(), "2026-07-28");
        assert!(res.get("ttlMs").as_index().is_some());
        assert_eq!(res.get("cacheScope").as_str().unwrap(), "public");
        assert_eq!(
            res.get("_meta")
                .get("io.modelcontextprotocol/serverInfo")
                .get("name")
                .as_str()
                .unwrap(),
            "stepper"
        );
        let r = ask(
            &mut s,
            &format!(r#"{{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{{{meta}}}}}"#),
        );
        let v = parse(&r).unwrap();
        assert_eq!(v.get("result").get("tools").as_array().len(), 3);
        assert_eq!(v.get("result").get("resultType").as_str().unwrap(), "complete");

        // Without a version and without a legacy session: malformed.
        let r = ask(&mut s, r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#);
        assert_eq!(parse(&r).unwrap().get("error").get("code").as_f64(), Some(-32602.0));
        // An unknown version: refused, naming what is supported.
        let r = ask(
            &mut s,
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/list","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"1900-01-01"}}}"#,
        );
        let v = parse(&r).unwrap();
        assert_eq!(v.get("error").get("code").as_f64(), Some(-32022.0));
        assert_eq!(v.get("error").get("data").get("requested").as_str().unwrap(), "1900-01-01");
        assert!(!v.get("error").get("data").get("supported").as_array().is_empty());
    }

    #[test]
    fn errors() {
        let mut s = server();
        let code = |r: String| parse(&r).unwrap().get("error").get("code").as_f64();
        assert_eq!(code(ask(&mut s, "{nope")), Some(-32700.0));
        assert_eq!(code(ask(&mut s, "[]")), Some(-32600.0));
        ask(&mut s, r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#);
        assert_eq!(code(ask(&mut s, r#"{"jsonrpc":"2.0","id":2,"method":"nope"}"#)), Some(-32601.0));
        assert_eq!(
            code(ask(
                &mut s,
                r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"nope","arguments":{}}}"#
            )),
            Some(-32602.0)
        );
        // A tool's own failure is a result the model can read.
        let r = ask(
            &mut s,
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"inspect","arguments":{"file":"/no/such/file.step"}}}"#,
        );
        let v = parse(&r).unwrap();
        assert_eq!(v.get("result").get("isError").as_bool(), Some(true));
        // Responses to us need no answer; batches get one array back.
        assert!(s.handle(r#"{"jsonrpc":"2.0","id":9,"result":{}}"#).is_none());
        let r = ask(
            &mut s,
            r#"[{"jsonrpc":"2.0","id":5,"method":"ping"},{"jsonrpc":"2.0","method":"notifications/cancelled"}]"#,
        );
        assert_eq!(parse(&r).unwrap().as_array().len(), 1);
    }
}
