# Stepper

A very fast 3D viewer for macOS: open or drop a **STEP** (`.step`, `.stp`) or **Parasolid** (`.x_t`) file and see it in 3D. It is written in Rust, from the parser to the Metal renderer.

## Build and run

```sh
cargo run --release -p stepper -- path/to/model.step   # run directly
scripts/bundle.sh                                     # build dist/Stepper.app
open dist/Stepper.app                                 # or double-click a .step in Finder
```

The toolchain is pinned in `rust-toolchain.toml`; rustup installs it automatically.

## Using it

| Action | Mouse / trackpad | Keys |
|---|---|---|
| Orbit | left-drag, two-finger scroll | |
| Pan | right/middle-drag, ⇧ + two-finger scroll | |
| Zoom (to cursor) | wheel, pinch, ⌘ + two-finger scroll | |
| Roll | trackpad rotate | |
| Fit all | double-click, double-tap | F, Space |
| Standard views | toolbar | 0 Iso, 1 Front, 2 Back, 3 Left, 4 Right, 5 Top, 6 Bottom |
| Select part | click (or in the tree) | Esc clears |
| Hide selected / show all | tree eye icon | H / ⇧H |
| Edges on/off, perspective/ortho | toolbar | E, P |
| Open | drop a file, toolbar | ⌘O |

## Layout

| Crate | What |
|---|---|
| `crates/kernel` | B-rep IR, NURBS, curves and surfaces, tessellator |
| `crates/step` | parallel STEP (AP203/214/242) reader |
| `crates/xt` | Parasolid XT text reader |
| `crates/loader` | format detection, tessellation, scene flattening |
| `crates/app` | the viewer (winit + wgpu/Metal + egui) |
| `crates/cli` | `stepper-bench` headless loader and benchmark |

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for design decisions and measurements.
