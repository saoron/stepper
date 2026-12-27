//! `stepper --mcp` end to end: a client session over the real binary's
//! stdio, on the test assembly. Renders need a GPU (CI has one).

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use stepper_gltf::json::{Value, parse};

struct Client {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    next_id: u32,
}

impl Client {
    fn start() -> Client {
        let mut child = Command::new(env!("CARGO_BIN_EXE_stepper"))
            .arg("--mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("start stepper --mcp");
        let stdin = child.stdin.take();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Client {
            child,
            stdin,
            stdout,
            next_id: 1,
        }
    }

    fn send(&mut self, line: &str) {
        let w = self.stdin.as_mut().unwrap();
        writeln!(w, "{line}").unwrap();
        w.flush().unwrap();
    }

    /// A request; its reply line.
    fn request(&mut self, method: &str, params: &str) -> String {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"{method}","params":{params}}}"#
        ));
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        assert!(line.ends_with('\n'), "one message per line");
        let v = parse(&line).expect("valid JSON");
        assert_eq!(v.get("id").as_index(), Some(id as usize), "{line}");
        line
    }

    fn call(&mut self, tool: &str, args: &str) -> String {
        self.request("tools/call", &format!(r#"{{"name":"{tool}","arguments":{args}}}"#))
    }
}

fn testdata(name: &str) -> String {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata")
        .join(name);
    // JSON-escaped, for Windows paths.
    p.to_string_lossy().replace('\\', "\\\\")
}

/// A decoded image: width, height, RGBA rows.
type Image = (u32, u32, Vec<u8>);

/// Whether a tool result is an error, its text, and its decoded images.
fn content(reply: &str) -> (bool, String, Vec<Image>) {
    let v = parse(reply).unwrap();
    let r = v.get("result");
    let mut text = String::new();
    let mut images = Vec::new();
    for c in r.get("content").as_array() {
        match &*c.get("type").as_str().unwrap() {
            "text" => {
                text.push_str(&c.get("text").as_str().unwrap());
                text.push('\n');
            }
            "image" => {
                assert_eq!(c.get("mimeType").as_str().unwrap(), "image/png");
                let png = unbase64(&c.get("data").as_str().unwrap());
                let dec = png::Decoder::new(std::io::Cursor::new(png));
                let mut rd = dec.read_info().unwrap();
                let mut buf = vec![0; rd.output_buffer_size().unwrap()];
                let info = rd.next_frame(&mut buf).unwrap();
                assert_eq!(info.color_type, png::ColorType::Rgba);
                buf.truncate(info.buffer_size());
                images.push((info.width, info.height, buf));
            }
            t => panic!("unexpected content type {t}"),
        }
    }
    (r.get("isError").as_bool().unwrap(), text, images)
}

fn unbase64(s: &str) -> Vec<u8> {
    let val = |c: u8| match c {
        b'A'..=b'Z' => c - b'A',
        b'a'..=b'z' => c - b'a' + 26,
        b'0'..=b'9' => c - b'0' + 52,
        b'+' => 62,
        b'/' => 63,
        _ => panic!("not base64: {c}"),
    };
    let mut out = Vec::new();
    for q in s.as_bytes().chunks(4) {
        let n = q.iter().filter(|&&c| c != b'=').count();
        let mut v = 0u32;
        for (i, &c) in q.iter().enumerate() {
            v |= if c == b'=' { 0 } else { (val(c) as u32) << (18 - 6 * i) };
        }
        out.extend_from_slice(&v.to_be_bytes()[1..n]);
    }
    out
}

fn pixel(img: &Image, x: u32, y: u32) -> [u8; 3] {
    let i = ((y * img.0 + x) * 4) as usize;
    [img.2[i], img.2[i + 1], img.2[i + 2]]
}

#[test]
fn session() {
    let glb = testdata("assembly.glb");
    let mut c = Client::start();

    let r = c.request(
        "initialize",
        r#"{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}"#,
    );
    let v = parse(&r).unwrap();
    assert_eq!(v.get("result").get("protocolVersion").as_str().unwrap(), "2025-06-18");
    c.send(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);

    let r = c.request("tools/list", "{}");
    let v = parse(&r).unwrap();
    assert_eq!(v.get("result").get("tools").as_array().len(), 3);

    // The tree, with ids, counts and bounds.
    let (err, text, _) = content(&c.call("inspect", &format!(r#"{{"file":"{glb}"}}"#)));
    assert!(!err, "{text}");
    assert!(text.contains("assembly.glb: glTF"), "{text}");
    assert!(text.contains("1,148 triangles"), "{text}");
    assert!(text.contains("Size 100 × 60 × 30 mm"), "{text}");
    assert!(text.contains("Hidden in the file: Clearance envelope (#10)"), "{text}");
    assert!(text.contains("    #2 Bolts ×4  x -45.26..45.2"), "{text}");
    assert!(text.contains("    #5 Knob  x -8..8 y -8..8 z 10..26"), "{text}");
    // Loaded once: the second call says so.
    let (_, text, _) = content(&c.call(
        "inspect",
        &format!(r#"{{"file":"{glb}","filter":"BLOCK","limit":1}}"#),
    ));
    assert!(text.contains("already loaded"), "{text}");
    assert!(text.contains("2 nodes matching \"BLOCK\""), "{text}");
    assert!(text.contains("#3 Block A") && text.contains("in assembly / Base plate"), "{text}");
    assert!(text.contains("… 1 more (limit 1)"), "{text}");

    // Two views; the cover hidden (a ghost), the knob highlighted.
    let (err, text, images) = content(&c.call(
        "render",
        &format!(
            r#"{{"file":"{glb}","views":["front","top"],"width":320,"height":240,"hide":["cover"],"highlight":["Knob"],"frame":["nothing like this"],"color":"red"}}"#
        ),
    ));
    assert!(!err, "{text}");
    assert_eq!(images.len(), 2);
    for img in &images {
        assert_eq!((img.0, img.1), (320, 240));
        // The background's top row, and something drawn in the middle.
        let top = pixel(img, 160, 0);
        assert!(top[2] > top[0] && top[2] > 120, "{top:?}");
        assert_ne!(pixel(img, 160, 120), pixel(img, 160, 2));
    }
    assert!(text.contains("Image 1: front view; screen right is +X, up is +Z"), "{text}");
    assert!(text.contains("Image 2: top view; screen right is +X, up is +Y"), "{text}");
    assert!(text.contains("Shown: 12 of 14 instances; 2 hidden."), "{text}");
    assert!(text.contains("Hidden by the file (show them with show): Clearance envelope (#10)."), "{text}");
    assert!(text.contains("Highlighted: Knob (#5)."), "{text}");
    assert!(text.contains("Matched nothing: \"nothing like this\""), "{text}");
    assert!(text.contains("Ignored unknown argument(s): color"), "{text}");

    // From the top, the middle of the image is the knob (the cover and the
    // envelope are hidden, and ghosts are not hit); a corner is background.
    let (err, text, _) = content(&c.call(
        "pick",
        &format!(r#"{{"file":"{glb}","image":2,"points":[[160,120],[2,2],[400,10]]}}"#),
    ));
    assert!(!err, "{text}");
    assert!(text.contains("(160, 120): #5 Knob (in assembly / Base plate); hit at"), "{text}");
    assert!(text.contains("(2, 2): nothing there"), "{text}");
    assert!(text.contains("(400, 10): outside the image"), "{text}");
    let (err, text, _) = content(&c.call(
        "pick",
        &format!(r#"{{"file":"{glb}","image":3,"points":[[1,1]]}}"#),
    ));
    assert!(err && text.contains("there is no image 3"), "{text}");

    // Cut through the middle, seen from the front: the knob's section, on
    // the plane, inside the cover. Whole, the cover is what is hit.
    let front = |section: &str| {
        format!(r#"{{"file":"{glb}","view":"front","projection":"ortho","width":320,"height":240{section}}}"#)
    };
    let (err, text, whole) = content(&c.call("render", &front("")));
    assert!(!err, "{text}");
    let (err, text, cut) = content(&c.call("render", &front(r#","hide":["cover"],"section":"-y=1""#)));
    assert!(!err, "{text}");
    assert!(text.contains("Cut away: Y < 1 mm."), "{text}");
    let differ = (0..240)
        .flat_map(|y| (0..320).map(move |x| (x, y)))
        .filter(|&(x, y)| pixel(&whole[0], x, y) != pixel(&cut[0], x, y))
        .count();
    assert!(differ > 1000, "{differ}");
    let (err, text, _) = content(&c.call(
        "pick",
        &format!(r#"{{"file":"{glb}","points":[[160,110]]}}"#),
    ));
    assert!(!err, "{text}");
    assert!(text.contains("#5 Knob") && text.contains(", 1, "), "{text}");
    let (err, text, _) = content(&c.call("render", &front(r#","section":"q=3""#)));
    assert!(err && text.contains("section must be planes"), "{text}");

    // A drawing renders in plan view.
    let (err, text, images) = content(&c.call(
        "render",
        &format!(r#"{{"file":"{}","width":200,"height":150}}"#, testdata("drawing.dxf")),
    ));
    assert!(!err, "{text}");
    assert!(text.contains("orthographic") && text.contains("top view"), "{text}");
    assert_eq!(images.len(), 1);

    // Tool failures are results the model can read.
    let (err, text, _) = content(&c.call("inspect", r#"{"file":"/no/such/model.step"}"#));
    assert!(err && text.contains("/no/such/model.step"), "{text}");
    let (err, text, _) = content(&c.call(
        "render",
        &format!(r#"{{"file":"{glb}","view":"sideways"}}"#),
    ));
    assert!(err && text.contains("Unknown view \"sideways\""), "{text}");

    // A 2026-07-28 request on the same process.
    let r = c.request(
        "tools/call",
        &format!(
            r#"{{"_meta":{{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{{}}}},"name":"inspect","arguments":{{"file":"{glb}","depth":0}}}}"#
        ),
    );
    let v = parse(&r).unwrap();
    assert_eq!(v.get("result").get("resultType").as_str().unwrap(), "complete");
    assert_eq!(v.get("result").get("isError").as_bool(), Some(false));

    // Closing stdin ends the server.
    drop(c.stdin.take());
    let status = c.child.wait().unwrap();
    assert!(status.success());
}

#[test]
fn value_helpers_hold() {
    // The test's own decoder agrees with a known vector.
    assert_eq!(unbase64("Zm9vYmFy"), b"foobar");
    assert_eq!(unbase64("Zm8="), b"fo");
    assert!(matches!(parse("{}").unwrap(), Value::Obj(_)));
}
