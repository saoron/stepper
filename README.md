<p align="center"><img src="packaging/logo.svg" alt="Stepper" width="380"></p>

# Stepper

A very fast 3D viewer for macOS and Windows: open or drop a **STEP** (`.step`, `.stp`) or **Parasolid** (`.x_t`) model, or a **DXF** drawing (`.dxf`), and see it in 3D. It is written in Rust, from the parser to the renderer (Metal on macOS, DirectX 12 on Windows).

## Install

Downloads are on the [Releases](https://github.com/saoron/stepper/releases) page.

**macOS** (12 or later, Apple silicon or Intel): open `Stepper-<version>-macOS.dmg` and drag Stepper to Applications. From 0.2.0 the app is signed with a Developer ID and notarized by Apple, so it opens without warnings.

**Windows** (10 or 11, 64-bit): unzip `Stepper-<version>-Windows-x64.zip` and run `Stepper.exe`. It is a single file with nothing to install. The exe is not code-signed yet, so SmartScreen may warn the first time: click **More info › Run anyway**. To open files by double-clicking them, right-click a `.step` (or `.dxf`) file, choose **Open with › Choose another app**, browse to `Stepper.exe` and tick **Always**.

## Build and run

```sh
cargo run --release -p stepper -- path/to/model.step   # run directly
scripts/bundle.sh                                     # build dist/Stepper.app
scripts/release.sh                                    # macOS .dmg/.zip and Windows .zip
open dist/Stepper.app                                 # or double-click a .step in Finder
```

The toolchain is pinned in `rust-toolchain.toml`; rustup installs it automatically.

The Windows build is cross-compiled from a Mac with MinGW-w64 (`brew install mingw-w64`):

```sh
rustup target add x86_64-pc-windows-gnu
cargo build --release -p stepper --target x86_64-pc-windows-gnu
```

On Windows itself, `cargo build --release -p stepper` works with the usual MSVC toolchain.

### Releases

GitHub Actions (`.github/workflows/build.yml`) builds and tests every push on Windows and macOS. It renders `testdata/stairs.step` and `testdata/drawing.dxf` and keeps the screenshots. Pushing a tag `vX.Y.Z` that matches the version in `Cargo.toml` also signs and notarizes the macOS app with the Developer ID in the repository secrets, then publishes a release with the DMG, the macOS zip and the Windows zip. `scripts/release.sh` does the same on a Mac (see the comments at its top for the signing settings).

## Using it

The keys are shown the Mac way. On Windows, use Ctrl for ⌘ (redo is Ctrl+Y). The mouse wheel and touchpad scrolling zoom, and a left-drag orbits.

| Action | Mouse / trackpad | Keys |
|---|---|---|
| Orbit | left-drag, two-finger scroll | |
| Pan | right/middle-drag, ⇧ + two-finger scroll | |
| Zoom (to cursor) | wheel, pinch, ⌘ + two-finger scroll | |
| Roll | trackpad rotate | |
| Fit all | double-click, double-tap | F, Space |
| Standard views | view cube (click a face, edge or corner; drag to orbit), toolbar | 0 Iso, 1 Front, 2 Back, 3 Left, 4 Right, 5 Top, 6 Bottom |
| Select part | click (or in the tree) | Esc clears |
| Hide / isolate a part | right-click or ⌃-click it (in the view or the tree) | |
| Hide selected / show all | tree eye icon, right-click menu | H / ⇧H |
| Undo / redo hide, isolate, show all | toolbar, right-click menu | ⌘Z / ⇧⌘Z (or ⌃Z / ⇧⌃Z) |
| Explode | toolbar slider; all directions or along X / Y / Z | |
| Edges on/off, perspective/ortho | toolbar | E, P |
| Open | drop a file, toolbar | ⌘O |

### DXF drawings

- **Files:** ASCII and binary DXF, from R12 on. Units come from `$INSUNITS` (a drawing without units is read as millimetres).
- **Tree:** each layer is a tree node, with a node under it for each block reference. Layers that are off or frozen are listed but start hidden: click the eye to show them.
- **View:** a flat drawing opens from the top, in orthographic, on a light sheet, and the usual hide, isolate and select work on layers and blocks. A drawing with 3D content (3D faces, meshes) opens like a model.
- **Drawn:**
  - Lines, arcs, circles, ellipses, splines, and polylines with bulges and widths.
  - SOLID and TRACE, 3D faces, polyface, polygon and MESH surfaces.
  - Hatches: solid, gradient (drawn solid) and pattern hatches.
  - TEXT and MTEXT.
  - Blocks, with attributes and arrays.
  - Dimensions, through the block the CAD program saved with them.
  - Leader lines, without arrowheads.
- **Colours:** layer, ACI and true colours, and BYLAYER / BYBLOCK. White and near-white are drawn dark so they show on the sheet.
- **Not drawn:**
  - Linetypes: dashed lines are drawn solid.
  - Lineweights.
  - Raster images and OLE objects.
  - ACIS solids and regions (3DSOLID, REGION, BODY).
  - Proxy entities and points.
  - `stepper-bench -v file.dxf` lists what a file holds that was not drawn.
- **Text:** all text uses one built-in font, so widths can differ a little from the CAD program's SHX or TrueType fonts.

## Layout

| Crate | What |
|---|---|
| `crates/kernel` | B-rep IR, NURBS, curves and surfaces, tessellator |
| `crates/step` | parallel STEP (AP203/214/242) reader |
| `crates/xt` | Parasolid XT text reader |
| `crates/dxf` | DXF reader (ASCII and binary) and drawing builder: layers, blocks, hatches, text |
| `crates/loader` | format detection, tessellation, scene flattening |
| `crates/app` | the viewer (winit + wgpu on Metal / DirectX 12 + egui) |
| `crates/cli` | `stepper-bench` headless loader and benchmark |

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for design decisions and measurements.

## Brand

The logo and palette live in `packaging/`: `logo.svg` (mark and wordmark) and `mark.svg` (mark only). `python3 packaging/make_assets.py` renders the app icon (`packaging/icon.png`) and the in-app images (`crates/app/assets/`) from them; it needs `rsvg-convert` and Pillow. The UI palette is in `crates/app/src/brand.rs`.
