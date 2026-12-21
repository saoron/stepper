# Stepper architecture

Stepper is a macOS viewer for STEP (`.step`/`.stp`) and Parasolid (`.x_t`) files.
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

- **STEP reader.**
  - The file is memory-mapped and the DATA section is split into chunks at record boundaries.
  - Chunks are scanned and parsed in parallel, straight into a typed entity enum. There is no generic AST.
  - The assembly is built with union-find over representation groups, then placed using the item-defined transforms.
  - Parts are built in parallel.
  - Representations attached only to SHAPE_ASPECTs are ignored, since they duplicate geometry.
- **Kernel and tessellator.**
  - Edges are discretized once per part, so adjacent faces share boundary points and the mesh is watertight.
  - Each face's loops are mapped to the surface's (u, v) parameter space, including closed surfaces with seams, poles, and windings that close at a pole.
  - Faces are triangulated with metric-scaled constrained Delaunay (spade). Interior points come from a curvature grid.
  - Over a 310-file corpus (895k faces), 0.003% of faces fail. A failed face is skipped and reported; it never blocks the file.
- **Renderer.**
  - A part used once is transformed to world space and merged into one big draw. A part used two or more times is GPU-instanced, so 1,155 instances cost 149 draws.
  - Vertices are 28 bytes: position f32×3, normal snorm16×4, colour RGBA8, object id.
  - Depth is reversed-Z with an infinite far plane (Depth32Float), so there is no z-fighting at any zoom.
  - 4× MSAA is resolved to an sRGB surface; egui draws in the same pass.
  - Frames render only on input or animation. An idle window uses no GPU.
  - Picking is a 1×1 render of object id + depth, read back immediately. It drives selection, orbit about the point under the cursor, and zoom to cursor.
- **Startup.**
  - A file passed on the command line starts loading in the first line of `main()`, before AppKit is up.
  - A Finder/Dock open arrives as an Apple Event. Window creation is deferred to `about_to_wait`, so that event is handled first, and parsing overlaps window and GPU creation.
  - The loader waits for the GPU device only for the final upload.

## Measured (Apple M1 Max, release build)

| File | Size | Parse+build | Tessellate | Upload | Triangles | Draws |
|---|---|---|---|---|---|---|
| KiCad board assembly | 22 MB | 31 ms | 39 ms | 4 ms | 439k | 149 |
| Creo assembly (M2V) | 114 MB | 137 ms | 114 ms | 22 ms | 817k | 88 |
| Large structure (14 parts, 44k faces) | 109 MB | 133 ms | 240 ms | — | 1.05M | 10 |

- Launch to first frame with the model, opening the 22 MB board from Finder: about 250 ms. About 140 ms of that is AppKit launch and about 30 ms is window creation.
- Orbiting holds the display rate (120 Hz ProMotion).
- GPU headroom, measured offscreen at 2800×1800 with 4× MSAA and no vsync (`STEPPER_BENCH`):

  | Model | Triangles | GPU time per frame | Frame rate |
  |---|---|---|---|
  | KiCad board | 439k | 0.71 ms | 1,400 fps |
  | M2V | 817k | 0.97 ms | 1,030 fps |
  | Large structure | 1.05M | 0.91 ms | 1,100 fps |

  Per-frame CPU work is a handful of draw calls plus egui (well under 1 ms).

## Debug switches (environment variables)

| Variable | Effect |
|---|---|
| `STEPPER_TRACE=1` | Print a startup timeline (window, GPU, parse, upload, first frame). |
| `STEPPER_CAPTURE=out.png` | Render the loaded file, save a PNG, exit. |
| `STEPPER_CLICK=fx,fy` | With capture: click at a window fraction first (tests picking and selection). |
| `STEPPER_BENCH=N` | Orbit for N frames on screen, then N frames offscreen (GPU-bound); print both. |

`stepper-bench [-v] [--instances] files…` loads files headlessly and prints timings and tessellation health.
