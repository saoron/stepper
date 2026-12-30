# Stepper architecture

Stepper is a viewer for STEP (`.step`/`.stp`) and Parasolid (`.x_t`) files, built for macOS and also shipped for Windows.
It is built for speed: open a file and see it in 3D, at full frame rate, within moments.

## Why Rust

Opening a file is mostly CPU work: parsing hundreds of MB of text, rebuilding B-rep geometry, and tessellating thousands of faces.

- That work needs native speed and easy parallelism without data races.
- Rust gives both (rayon, `Send`/`Sync`), with no GC pauses.
- It produces a single small binary that starts in milliseconds.

No existing open-source STEP stack was fast enough to embed. OCCT is accurate but slow to load large assemblies and heavy to ship. So the reader, geometry kernel and tessellator are our own, in pure Rust.

## Why winit + wgpu + egui (and not the alternatives)

What decides the choice is:
- how fast a frame can be put on screen while the user orbits a 1M+ triangle assembly;
- how quickly the window appears.

| Option | Verdict |
|---|---|
| **winit + wgpu (Metal) + egui** | **Chosen.** wgpu on macOS is a thin layer over Metal, so GPU work is the same as hand-written Metal. Per-frame CPU cost is a few draw calls. egui's immediate-mode UI costs about 0.1 ms per frame here and is drawn in the same render pass, with no compositing. Everything is one Rust toolchain and one binary. |
| Swift/AppKit shell + Rust core | Gives a native look, but means two languages, an FFI boundary and two build systems, with no speed advantage: the 3D view is Metal either way. |
| Tauri / Electron (WebGL/WebGPU) | Browser startup, JS↔native copies for meshes, and WebGL draw-call overhead. Slow first paint. |
| Bevy | A full game engine: ECS overhead, a heavy dependency tree and slower startup, none of which a viewer needs. |
| gpui (Zed) | Very fast 2D UI but no 3D viewport story; we would still need wgpu/Metal underneath. |
| iced / Slint | Workable, but a custom 3D viewport is less direct than egui + wgpu in one pass. |

## Data flow

```
file ──mmap──▶ reader (crates/step, crates/xt) ──▶ Model (B-rep IR, crates/kernel)
                    parallel chunked parse              │
                                                        ▼
                         tessellate parts in parallel (crates/kernel/tess.rs)
                                                        │
                                                        ▼
                     Scene: meshes + instances + tree (crates/loader)
                                                        │  background thread
                                                        ▼
                     GpuModel: baked + instanced buffers (crates/app/render.rs)
                                                        │  hand-off via EventLoopProxy
                                                        ▼
                                   main thread swaps it in and draws
```

DXF takes a shorter path. `crates/dxf` reads the file and builds meshes directly: a drawing has no B-rep and no faces to tessellate. The loader turns its layers and block references into the same `Scene`.

glTF takes the same short path. `crates/gltf` reads a GLB into meshes and a node tree, and the loader places the tree into the `Scene`. STL and Blender files do the same through `crates/stl` and `crates/blend`.

- **STEP reader.**
  - The file is memory-mapped and the DATA section is split into chunks at record boundaries.
  - Chunks are scanned and parsed in parallel, straight into a typed entity enum. There is no generic AST.
  - The assembly is built with union-find over representation groups, then placed using the item-defined transforms.
  - Parts are built in parallel.
  - Representations attached only to SHAPE_ASPECTs are ignored, since they duplicate geometry.
- **Kernel and tessellator.**
  - Edges are discretized once per part, so adjacent faces share boundary points and the mesh is watertight.
  - Each face's loops are mapped to the surface's (u, v) parameter space, including closed surfaces with seams, poles, and windings that close at a pole.
  - Faces are triangulated with metric-scaled constrained Delaunay (spade). Interior points come from a curvature grid, clipped to the face by scanline.
  - A face with one loop, no interior grid points and at most 96 boundary points (most of a PCB assembly) skips the CDT: ear clipping plus Lawson flips give the same Delaunay mesh, faster.
  - Interior grid points get a 1e-12 deterministic jitter before the CDT. A regular grid is all cocircular, which would push every Delaunay predicate into exact arithmetic.
  - Every result is checked against the boundary's vector area, which any correct triangulation of the face reproduces. If it fails, the face is triangulated once more with the boundary jittered too, and the better mesh is kept.
  - Over a 303-file STEP corpus (866k faces), 31 faces fail (0.004%); over 85 Parasolid files (461k faces), 104 (0.02%). A failed face is skipped and reported; it never blocks the file.
- **DXF reader and builder.**
  - **Reading.**
    - Group-code pairs come from ASCII or binary DXF.
    - Text is UTF-8, falling back to cp1252 for drawings older than AutoCAD 2007.
    - The reader keeps layers, blocks and entities in a `Document`.
  - **Building.**
    - The builder walks model space, or paper space when model space is empty.
    - INSERTs expand recursively, up to depth 24, with a full 4×4 transform: OCS, scale, rotation and arrays.
    - Entities on layer `0` inside a block take the reference's layer, and BYBLOCK takes the reference's colour, as in AutoCAD.
  - **Meshes.**
    - Each layer gets one merged mesh.
    - Each top-level block reference becomes a tree node.
    - References that share a block, layer and BYBLOCK colour share one mesh, so repeated symbols (pads, bolts) are GPU-instanced.
  - **Linework.**
    - Linework becomes coloured line lists (`Mesh::wires`), drawn whatever the edges toggle says.
    - Arcs are split to a sagitta tolerance scaled to the drawing.
  - **Fills.**
    - Hatches, SOLIDs, wide polylines and text become unlit triangles, each with a draw order (`Mesh::flat_order`). Later entities draw over earlier ones, and text over all fills.
    - Regions are filled even-odd by a constrained Delaunay triangulation (spade) and a parity flood fill.
    - Loops that are convex and do not overlap (pads, the bulk of a board drawing) are fanned instead. A round pad has every point on one circle, which pushes each Delaunay predicate into exact arithmetic; the fan cut the build of a 16 MB board drawing from 200 ms to 33 ms.
    - Pattern hatches become clipped families of dashed lines.
  - **Text.** Glyph outlines come from the bundled Ubuntu Light font (skrifa). Each glyph is triangulated once and cached.
  - **Limits.**
    - A hatch that would need over 5,000 lines per family is drawn as its outline.
    - A drawing past 80M vertices is cut short with a warning.
- **glTF reader.**
  - **JSON.**
    - A small borrowed parser: strings and numbers stay slices of the file until they are read.
    - A KiCad board export carries one primitive per B-rep face, so its JSON runs to megabytes. Lazy numbers keep that cheap.
  - **Buffers.**
    - The BIN chunk is used in place.
    - Buffer views are resolved in parallel. Meshopt-compressed views (`EXT_meshopt_compression` and `KHR_meshopt_compression`) are decoded at the same time, one view per task.
    - The decoder is a scalar port of meshoptimizer's reference decoders. It covers codec versions 0 and 1, the triangle and index-sequence codecs, and the octahedral, quaternion, exponential and colour filters.
    - Every length is checked, and a vertex stream must end exactly where its tail begins.
  - **Accessors.** Each component type gets its own monomorphized reader (a macro over a generic gather), so reading f32 or normalized i16 is a tight loop. Reading through function pointers instead doubled the build time of a 2M-triangle file. Sparse accessors patch the values afterwards.
  - **Meshes.**
    - Each glTF mesh merges its primitives into one kernel `Mesh`. Meshes are built in parallel.
    - Strips and fans become triangle lists. Lines, loops and line strips become wires.
    - A mesh without normals is drawn flat: each triangle gets its own corners.
    - glTF colours are linear. They become the sRGB vertex colours the renderer takes.
  - **Feature edges.**
    - A mesh has no B-rep edges, so the Edges toggle shows feature edges instead.
    - Vertices are welded by exact position (exporters repeat seam vertices verbatim), and triangle sides are sorted by welded ends.
    - A side used once is a border, and one used three or more times is non-manifold; both are drawn.
    - A side shared by two triangles is drawn when the normals of its two uses differ by more than about 8°, or 30° for flat normals the reader computed.
    - A side whose two uses share the same vertices is smooth by construction, and is skipped without a test.
    - Edges of a 947k-triangle mesh take 43 ms.
  - **Axes and tree.**
    - glTF is in metres and Y-up. The root transform scales by 1000 and turns +Y into +Z.
    - The tree comes from the default scene. The walk is iterative, with a guard against cycles. Several scene roots get one root above them, named after the scene or the file.
- **STL reader.**
  - A file is binary unless it opens with `solid`, goes on to a `facet` or `endsolid`, and has no NUL byte in its first 4 KB. `solid` alone does not decide: many binary headers start with it.
  - ASCII text is cut after `endfacet` lines into pieces of about 1 MB, parsed in parallel and joined in order. Binary records are read in parallel.
  - Normals are computed from the vertices, since stored ones are often zero or wrong. Each triangle gets its own corners, so shading is flat.
  - Feature edges come from the same code as glTF's (`crates/kernel/src/edges.rs`), with the 30° limit for computed normals.
- **Blender reader.**
  - **Container.**
    - A .blend file is a dump of Blender's memory: blocks tagged with their old addresses, and the "DNA", a description of every struct. Fields are read by name through the DNA, so one reader covers all versions.
    - Blender compresses in independent zstd frames with a table of them at the end; they are decoded in parallel. Files from before 3.0 are gzipped.
    - 5.0 changed the file header and widened the block headers. Both kinds are read.
    - Addresses are unique only within one datablock, so pointers are looked up among its own blocks first.
  - **Meshes.**
    - Geometry is in arrays of structs (3.x), named layers (4.x) or named attributes (5.x).
    - Face corners that share a vertex are joined across smooth edges (union-find), and each group gets one vertex with an angle-weighted normal. This gives Blender's own corner normals.
    - Polygons can be concave: they are fanned when convex and ear-clipped otherwise.
    - Feature edges come from the same code as glTF's.
    - Objects with the same mesh and the same colours share one mesh.
  - **Tree.**
    - It follows the view layer. An object in several collections goes in the first one that shows it, and branches with nothing to draw are dropped.
    - Hiding works on whole branches in the viewer, so a hidden object with visible children moves into a node of its own.
- **Renderer.**
  - A part used once is transformed to world space and merged into one big draw. A part used two or more times is GPU-instanced, so 1,155 instances cost 149 draws.
  - Vertices are 28 bytes: position f32×3, normal snorm16×4, colour RGBA8, object id.
  - Depth is reversed-Z with an infinite far plane (Depth32Float), so there is no z-fighting at any zoom.
  - 4× MSAA is resolved to an sRGB surface; egui draws in the same pass.
  - Frames render only on input or animation. An idle window uses no GPU.
  - Picking is a 1×1 render of object id + depth, read back immediately. It drives selection, the right-click menu, orbit about the point under the cursor, and zoom to cursor.
  - Lines need a wider target. When the pick hits no triangle, a second pass draws only lines, with a 9-pixel square around the cursor mapped onto the one pick pixel. A click within about 4 pixels of a line selects its layer or block.
  - Drawing fills have a zero normal; the fragment shader shades those flat, and the selection and hover tints still apply.
    - Their draw order rides in the normal's w and becomes a tiny depth bias, so coplanar fills stack in file order with no z-fighting.
    - In orthographic the bias is in clip space; in perspective it is relative.
  - Coated glass: a part whose name has the word `Ge` or `germanium`, or whose Blender material is a glossy shader coloured by a ramp over the viewing angle.
    - The fragment shader reflects the view ray and intersects it with up to 16 light cards (discs or rectangles, `crates/kernel/src/studio.rs`) in the globals. The result is the card's light times the coating's tint at that angle, through the Khronos PBR Neutral curve. No other lighting applies.
    - The cards come from the .blend file, or are a built-in set sized to the glass. They turn about Z with the camera's right axis, and stand exactly as in the file when that axis is the file camera's.
    - The glass is alpha-blended after the opaque parts, so the lens behind it shows. The blend has one alpha for all colours, so what shows through is dimmed but not tinted.
    - A part's coating is an index in its instance data, so these parts are always GPU-instanced, even when used once.
    - Animation is not played: cards stand where the file was saved.
  - Lines carry their own colour.
  - Hidden objects collapse in the vertex shaders, except in a ghost pass drawn last, which takes only hidden objects.
    - The ghost pass is alpha-blended and depth-tested against the visible parts, without writing depth.
    - Surface alpha grows with (1 − |n·v|)³, so faces seen edge-on (the outline) show most. Edges are drawn faint over it.
    - Ghosts are not picked. The pass is skipped while nothing is hidden.
    - Plan view turns ghosts off, so a drawing's hidden layers stay gone.
  - Explode: each object id has an offset (its centre's distance from the assembly centre, or one axis of it, scaled so the farthest part moves 1.5× the assembly radius) in a storage buffer. The slider only changes one uniform, so dragging it costs nothing.
  - Section view: up to three axis planes. A point is removed when it is on the removed side of all of them (`section.rs`). The fragment shaders drop those points, with a per-sample mask so the rim keeps its antialiasing.
    - Caps need no geometry. A view ray enters the kept part where it leaves the removed region. An additive pass without depth counts, per pixel, the faces beyond that point: +1 seen from inside, -1 from outside. The sum is the number of solids cut there. Colour and object id (in base 128) are summed with the same signs into half-float targets, as whole numbers so they cancel exactly.
    - A fullscreen pass then draws the caps at the plane's depth, hatched, with an outline where the neighbouring pixel's id differs. A pixel unlike its neighbours (a crack between two faces) takes after them. Picking runs the same count on one pixel.
    - Which triangles bound solids comes from the divergence theorem (`Mesh::solids`): a closed surface has ∮n dA = 0 and ∮x⊗n dA = V·I. A mesh that fails is split into bodies, and faces wound against their neighbours are found. This runs after the model is on screen, on the CPU meshes that are about to be freed, so loading does not wait for it.
    - The pipelines are made on first use. With the section view off, frames cost what they did. With it on, 1.4M triangles at 2800×1800 take 5.5 ms of GPU time instead of 1.2 ms (M1 Max).
  - The section view's planes (`planes.rs`) are a few triangles rebuilt every frame, depth-tested so that parts hide them. Their names and drag arrows are egui shapes. An arrow moves its plane by the pointer's travel along it on the screen.
  - The view cube and context menu are egui shapes. Cube labels are text meshes mapped onto the faces, so they turn and foreshorten with the cube.
- **Plan view.**
  - A scene with no depth (z extent under a millionth of its width) is a flat drawing. It opens from the top, in orthographic, on a light sheet instead of the blue gradient.
  - The next 3D model gets the user's projection back.
  - Until the camera is moved, a window resize refits the view. A window that settles to its size after the first frame still frames the whole sheet.
- **Startup.**
  - A file passed on the command line starts loading in the first line of `main()`, before AppKit is up.
  - A Finder/Dock open arrives as an Apple Event. Window creation is deferred to `about_to_wait`, so that event is handled first, and parsing overlaps window and GPU creation.
  - The loader waits for the GPU device only for the final upload.

- **MCP server** (`crates/app/src/mcp/`).
  - `stepper --mcp` is the app binary with no window, so every release ships it. `main()` checks for the flag before anything touches the console, because stdio is the client's pipes. On Windows a release exe is a GUI-subsystem program, and its standard handles are still the pipes the client passed.
  - JSON-RPC 2.0, one message per line. stdout carries only protocol messages; diagnostics go to stderr. Messages are parsed by the glTF reader's JSON parser and written by a small writer in `mcp/json.rs`, so the server adds no dependencies.
  - Both protocol eras are answered on one process. An `initialize` opens a legacy session (2024-11-05 to 2025-11-25). A request whose `_meta` names `io.modelcontextprotocol/protocolVersion` is served on its own (2026-07-28): `server/discover`, `resultType`, cache hints on listings, and `-32022` for a version the server does not know. A request with neither is refused as the 2026 revision requires.
  - Every tool call names its file. The three most recently used files stay loaded, keyed by canonical path and reloaded when their size or modification time changes.
  - The GPU (`Gpu::headless`: no surface, `Rgba8UnormSrgb`) and its pipelines are set up on the first render, in about 150 ms. A file's GPU buffers are built on its first render, and its CPU meshes are then dropped, as in the viewer.
  - `Renderer::snapshot` draws one frame into an offscreen texture with the same passes as the window (background, model, edges, ghosts) and reads it back. The axis triad is the viewer's own egui painter, run on a context of its own.
  - Selectors resolve to scene nodes, then to per-instance flags, the same hidden and selected bits the viewer uploads. Visibility starts as the file leaves it, then `show_only`, `show` and `hide` apply in that order.
  - `pick` keeps each image's camera, flags and explode offsets, and reruns the viewer's 1×1 pick pass at the given pixels.
  - A panic in a tool becomes a tool error rather than ending the server, and the GPU is set up afresh on the next render.
  - "Install MCP" in the settings menu (`mcp/install.rs`) registers the running executable with the agents it finds. Claude Code and Codex are set up through their own CLIs, looked up in the usual install folders because an app opened from the Finder gets a bare PATH. Claude Desktop and Cursor have their JSON settings edited: other members keep their exact text, a backup is left beside the file, the new file is swapped in whole, and invalid JSON is refused. A copy running from the disk image or a translocated download is refused, since its path will not last.
  - A 104 MB STEP assembly (3,215 instances, 1.5M triangles) loads in about 200 ms; two 1024×768 views of it then render in about 50 ms. A small file's inspect takes 2 ms.

- **Default app on Windows** (`crates/app/src/default_app.rs`). Windows lets only the user choose defaults. On the first run Stepper asks; if the answer is yes it registers its file types under `HKEY_CURRENT_USER` (a ProgID, `Capabilities` and `RegisteredApplications`) and opens its page in Settings. A file in Stepper's settings folder records that it asked. Copies in the temporary folder, as when run from inside the zip, do not ask. If the registered .exe is gone at launch, the running one takes its place.
- **Updates** (`crates/app/src/update.rs`, `resume.rs`).
  - `releases/latest` of the GitHub API names the version, the zip for this system and its SHA-256. The answer is kept for an hour in Stepper's settings folder. Releases must keep the asset names `…-macOS.zip` and `…-Windows-x64.zip`, with `Stepper.app` or `Stepper.exe` at the top.
  - Downloads use the system's `curl`, and archives `ditto` or `tar`, so there is no HTTP or TLS code in the app.
  - The zip is unpacked in `.stepper-update` beside the app, so the swap is two renames on one volume. Windows allows renaming a running .exe, though not deleting it.
  - On macOS the new app must pass `codesign --verify` against a requirement made from the running copy's identifier and team. A copy without a team (built from source) and Windows rely on the checksum alone.
  - Restart: the old version writes its file, window and view to a JSON file and starts the new one with `--resume`. The new one deletes that file once its window shows the document, and only then does the old one quit. If the new process ends first, the swap is undone. If Stepper was not in front, neither is the new window.
  - A copy run from the disk image, from Gatekeeper's translocation or from Cargo's target folder does not replace itself; it offers the web page.
  - `scripts/update-smoke.py` runs a whole update against a local server; CI does so on both systems.

## Measured (Apple M1 Max, release build)

Load time on the CPU, minimum of 30 runs of `stepper-bench`:

| File | Size | Parse | Build | Tessellate | Total | Triangles |
|---|---|---|---|---|---|---|
| KiCad board assembly (753 parts, 3,143 instances) | 84 MB | 19 ms | 6 ms | 22 ms | 50 ms | 650k |
| KiCad board assembly (128 parts, 1,054 instances) | 18 MB | 5 ms | 2 ms | 16 ms | 24 ms | 432k |
| Creo assembly (3,955 parts) | 114 MB | 28 ms | 13 ms | 57 ms | 104 ms | 817k |
| PCB fabrication drawing, DXF (596 layers and blocks) | 16 MB | 17 ms | 32 ms | – | 52 ms | 1.28M |
| KiCad board export, GLB (1,162 parts) | 12.7 MB | 16 ms | 12 ms | – | 32 ms | 276k |
| Mechanical assembly, GLB (38 parts) | 63 MB | 0.3 ms | 56 ms | – | 59 ms | 2.12M |
| Board assembly, GLB with meshopt (951 parts) | 5.3 MB | 2.8 ms | 7.9 ms | – | 12 ms | 488k |

- Launch to first frame with the model, opening the 84 MB board: about 240 ms. About 190 ms of that is AppKit launch, window creation and the first display pass; the 50 ms load runs alongside it.
- Orbiting holds the display rate (120 Hz ProMotion).
- GPU headroom, measured offscreen at 2800×1800 with 4× MSAA and no vsync (`STEPPER_BENCH`):

  | Model | Triangles | GPU time per frame | Frame rate |
  |---|---|---|---|
  | KiCad board | 439k | 0.71 ms | 1,400 fps |
  | Creo assembly | 817k | 0.97 ms | 1,030 fps |
  | Large structure | 1.05M | 0.91 ms | 1,100 fps |

  Per-frame CPU work is a handful of draw calls plus egui (well under 1 ms).

## Windows

The same code builds for Windows; only the platform shell differs.

- **Renderer:** wgpu picks DirectX 12 (Vulkan as a fallback). Shaders are compiled with FXC, which ships with Windows, so the app needs no extra DLLs.
- **Executable:** a release build is a GUI-subsystem `.exe`. When it is started from a terminal it attaches to that console, so diagnostics still print. `crates/app/build.rs` embeds the icon (`packaging/windows/stepper.ico`, made by `make_assets.py`) and version info. The title bar and taskbar take their icon from that resource.
- **Fonts and keys:** Segoe UI is the UI font, and the view cube uses Bahnschrift at bold weight and condensed width (Windows' DIN, close to the macOS DIN Condensed). Shortcut labels are written the Mac way in the code, and `ui::keys` turns them into Ctrl notation.
- **Input:** Windows reports touchpad scrolling as wheel steps, so it zooms rather than orbits.
- **Release build:** cross-compiled from macOS for `x86_64-pc-windows-gnu` with MinGW-w64, which `scripts/release.sh` does when MinGW is installed. The result links only system DLLs, including the universal C runtime.

## Debug switches (environment variables)

| Variable | Effect |
|---|---|
| `STEPPER_TRACE=1` | Print a startup timeline (window, GPU, parse, upload, first frame). |
| `STEPPER_CAPTURE=out.png` | Render the loaded file, save a PNG, exit. |
| `STEPPER_CLICK=fx,fy` | With capture: click at a window fraction first (tests picking and selection). |
| `STEPPER_CLICK_AT=x,y,z[,dx,dy]` | With capture: click where that model point (mm) lands, offset by dx, dy pixels. It does not depend on the window size, which makes it the reliable way to test line picking. |
| `STEPPER_RCLICK=fx,fy` | With capture: open the right-click menu there. |
| `STEPPER_VIEW=x,y,z` | With capture: look from that direction, as a view cube click does. |
| `STEPPER_HIDE=name[,name…]` | With capture: hide the tree nodes with those names first (shows the ghosts). |
| `STEPPER_PANEL=mcp\|update\|default\|section` | With capture: open the section settings, or the "Install MCP" or "Software update" window, or the offer to be the default app. |
| `STEPPER_SECTION=y,-x=12.5` | With capture or bench: section view with these planes (`-` removes the low side; without a position, through the middle). |
| `STEPPER_DRAG=y,dx,dy` | With capture and `STEPPER_PANEL=section`: drag the section plane's arrow by that many pixels. |
| `STEPPER_UPDATE_FEED=url` | Look for updates there (JSON like GitHub's `releases/latest`), at once and without the cache. |
| `STEPPER_UPDATE_NOW=1` | Install an update as soon as it is found, without a click. |
| `STEPPER_EXPLODE=t[,x\|y\|z]` | With capture: explode by `t` (0–1), in all directions or along one axis. |
| `STEPPER_BENCH=N` | Orbit for N frames on screen, then N frames offscreen (GPU-bound); print both. |

`stepper-bench [-v] [--instances] files…` loads files headlessly and prints timings and tessellation health.
